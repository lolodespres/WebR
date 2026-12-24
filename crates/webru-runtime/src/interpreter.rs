//! L'interpréteur : parcourt l'AST et l'exécute.
//!
//! ## L'arène
//!
//! Toutes les variables vivent dans un seul `Vec<Value>`. Un [`Frame`] (les variables d'un
//! appel de fonction) ne contient que des index dans ce vecteur. À la fin d'un appel, on coupe
//! le vecteur là où il commençait : toutes les variables de l'appel disparaissent d'un coup.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::io::Write;
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use webru_parser::Span;
use webru_parser::ast::*;

use crate::array::{Array, Key};
use crate::builtins;
use crate::database::{Database, NoDatabase};
use crate::error::RuntimeError;
use crate::request::{Request, Response, session_data};
use crate::text::Text;
use crate::value::Value;

/// Profondeur maximale (appels et expressions imbriquées confondus). Une récursion infinie
/// donne ainsi une erreur webRu au lieu de faire planter le processus.
const MAX_DEPTH: usize = 20_000;
/// Pile assez grande pour `MAX_DEPTH`. Le système ne réserve que ce qui est utilisé.
const STACK_SIZE: usize = 512 * 1024 * 1024;
/// Tableaux et Options imbriqués : comparer ou libérer une valeur est récursif.
const MAX_NESTING: usize = 256;
/// Lire l'heure a un coût : on ne le fait qu'une fois tous les `CLOCK_INTERVAL` pas.
const CLOCK_INTERVAL: u32 = 1024;

type Result<T> = std::result::Result<T, RuntimeError>;

/// Exécute un script hors du web, sans base de données ; `echo` écrit dans `output`.
pub fn run(program: &Program, output: &mut (dyn Write + Send)) -> Result<()> {
    handle(program, &Request::default(), &mut NoDatabase, output).map(|_| ())
}

/// Exécute un script pour répondre à une requête ; `echo` écrit dans `output`. Les écritures dans
/// `database` ne sont validées que si tout le script réussit.
pub fn handle(
    program: &Program,
    request: &Request,
    database: &mut dyn Database,
    output: &mut (dyn Write + Send),
) -> Result<Response> {
    let start = Span { line: 1, col: 1 };
    // Un thread à part, uniquement pour choisir la taille de sa pile. `scope` garantit qu'il se
    // termine avant la fin de la fonction : il peut donc emprunter `program` et `output`.
    thread::scope(|scope| {
        let handle = thread::Builder::new()
            .stack_size(STACK_SIZE)
            .spawn_scoped(scope, || {
                Interpreter::new(program, request, database, output)?.script(program)
            })
            .map_err(|err| RuntimeError::new(start, format!("démarrage impossible : {err}")))?;
        handle
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

fn error<T>(span: Span, message: impl Into<String>) -> Result<T> {
    Err(RuntimeError::new(span, message))
}

/// Ce qui se passe après une instruction.
enum Flow {
    Next,
    Break,
    Continue,
    Return(Option<Value>),
}

/// Les variables d'un appel : nom -> index dans l'arène.
struct Frame<'p> {
    /// Fichier du code en cours.
    file: usize,
    /// Taille de l'arène au début de l'appel.
    base: usize,
    slots: HashMap<&'p str, usize>,
}

/// `'p` : la durée de vie du programme. L'interpréteur emprunte l'AST sans le copier.
struct Interpreter<'p, 'o> {
    program: &'p Program,
    functions: HashMap<&'p str, &'p Function>,
    arena: Vec<Value>,
    frame: Frame<'p>,
    depth: usize,
    output: &'o mut (dyn Write + Send),
    response: Response,
    database: &'o mut dyn Database,
    html: bool,
    /// Heure limite, et la durée correspondante pour le message.
    deadline: Option<(Instant, Duration)>,
    expired: bool,
    steps: u32,
}

impl<'p, 'o> Interpreter<'p, 'o> {
    fn new(
        program: &'p Program,
        request: &Request,
        database: &'o mut dyn Database,
        output: &'o mut (dyn Write + Send),
    ) -> Result<Self> {
        let mut functions = HashMap::new();
        for function in &program.functions {
            if builtins::exists(&function.name) {
                let message = format!("`{}` est déjà une fonction native", function.name);
                return Err(RuntimeError::new(function.span, message).in_file(function.file));
            }
            functions.insert(function.name.as_str(), function);
        }
        Ok(Interpreter {
            program,
            functions,
            // Les superglobales occupent les premières cases.
            arena: request.superglobals().into(),
            frame: Frame {
                file: 0,
                base: SUPERGLOBALS.len(),
                slots: HashMap::new(),
            },
            depth: 0,
            output,
            response: Response::default(),
            database,
            html: request.html,
            deadline: request
                .time_limit
                .map(|limit| (Instant::now() + limit, limit)),
            expired: false,
            steps: 0,
        })
    }

    fn script(mut self, program: &'p Program) -> Result<Response> {
        self.block(&program.body)?;
        let failed = |message| RuntimeError::new(Span { line: 1, col: 1 }, message);
        // `$session` est la première superglobale.
        self.response.session = session_data(&self.arena[0]).map_err(failed)?;
        // En tout dernier : plus rien ne peut échouer dans le script après la validation.
        self.database.commit().map_err(failed)?;
        Ok(self.response)
    }

    /// Exécute `action` un niveau plus bas. Le compteur est rétabli même en cas d'erreur.
    fn nested<T>(&mut self, span: Span, action: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.check_time(span)?;
        if self.depth >= MAX_DEPTH {
            return error(
                span,
                "récursion trop profonde : une fonction s'appelle sans fin ?",
            );
        }
        self.depth += 1;
        let result = action(self);
        self.depth -= 1;
        result
    }

    /// Une fois le délai dépassé, chaque pas échoue : un `catch` ne peut pas relancer le script.
    fn check_time(&mut self, span: Span) -> Result<()> {
        let Some((deadline, limit)) = self.deadline else {
            return Ok(());
        };
        self.steps = self.steps.wrapping_add(1);
        if self.expired || (self.steps.is_multiple_of(CLOCK_INTERVAL) && Instant::now() > deadline)
        {
            self.expired = true;
            return error(
                span,
                format!("script trop long : arrêté après {} s", limit.as_secs_f32()),
            );
        }
        Ok(())
    }

    // --- Variables --------------------------------------------------------------

    fn find(&self, name: &str) -> Option<usize> {
        match self.frame.slots.get(name) {
            Some(slot) => Some(*slot),
            None => SUPERGLOBALS.iter().position(|known| *known == name),
        }
    }

    fn slot(&self, name: &str, span: Span) -> Result<usize> {
        match self.find(name) {
            Some(slot) => Ok(slot),
            None => error(span, format!("la variable `${name}` n'existe pas")),
        }
    }

    /// Crée la variable, ou la remplace sans vérifier son type.
    fn declare(&mut self, name: &'p str, value: Value) {
        if let Some(slot) = self.find(name) {
            self.arena[slot] = value;
        } else {
            self.frame.slots.insert(name, self.arena.len());
            self.arena.push(value);
        }
    }

    // --- Instructions -----------------------------------------------------------

    fn block(&mut self, block: &'p [Stmt]) -> Result<Flow> {
        for stmt in block {
            match self.nested(stmt.span, |i| i.statement(stmt))? {
                Flow::Next => {}
                other => return Ok(other),
            }
        }
        Ok(Flow::Next)
    }

    fn statement(&mut self, stmt: &'p Stmt) -> Result<Flow> {
        match &stmt.kind {
            StmtKind::Expr(expr) => {
                // Seul endroit où l'appel d'une fonction sans valeur de retour est permis.
                self.eval_optional(expr)?;
            }
            StmtKind::Echo(values) => {
                for expr in values {
                    let text = self.text(expr)?;
                    if self.html && text.is_untrusted() {
                        return error(
                            expr.span,
                            "ce texte contient des données du visiteur : passe-les par `htmlspecialchars(...)` avant de les afficher",
                        );
                    }
                    self.output.write_all(text.as_bytes()).map_err(|err| {
                        RuntimeError::new(stmt.span, format!("écriture impossible : {err}"))
                    })?;
                }
            }
            StmtKind::Assign { target, op, value } => self.assign(target, *op, value)?,
            StmtKind::If {
                branches,
                otherwise,
            } => {
                for (condition, body) in branches {
                    if self.condition(condition)? {
                        return self.block(body);
                    }
                }
                if let Some(body) = otherwise {
                    return self.block(body);
                }
            }
            StmtKind::While { condition, body } => {
                while self.condition(condition)? {
                    match self.block(body)? {
                        Flow::Next | Flow::Continue => {}
                        Flow::Break => break,
                        flow @ Flow::Return(_) => return Ok(flow),
                    }
                }
            }
            StmtKind::Foreach {
                array,
                key,
                value,
                body,
            } => {
                let Value::Array(items) = self.eval(array)? else {
                    return error(array.span, "`foreach` parcourt un tableau");
                };
                // `items` partage le tableau : le modifier dans la boucle en crée une copie, le
                // parcours n'est donc pas perturbé.
                for (item_key, item) in items.entries() {
                    if let Some(name) = key {
                        self.declare(name, item_key.clone().into());
                    }
                    self.declare(value, item.clone());
                    match self.block(body)? {
                        Flow::Next | Flow::Continue => {}
                        Flow::Break => break,
                        flow @ Flow::Return(_) => return Ok(flow),
                    }
                }
            }
            StmtKind::Break => return Ok(Flow::Break),
            StmtKind::Continue => return Ok(Flow::Continue),
            StmtKind::Return(None) => return Ok(Flow::Return(None)),
            StmtKind::Return(Some(expr)) => return Ok(Flow::Return(Some(self.eval(expr)?))),
        }
        Ok(Flow::Next)
    }

    fn condition(&mut self, expr: &'p Expr) -> Result<bool> {
        match self.eval(expr)? {
            Value::Bool(value) => Ok(value),
            other => error(
                expr.span,
                format!("un bool est attendu ici, pas {}", other.type_name()),
            ),
        }
    }

    fn text(&mut self, expr: &'p Expr) -> Result<Text> {
        self.eval(expr)?
            .to_text()
            .map_err(|message| RuntimeError::new(expr.span, message))
    }

    fn key(&mut self, expr: &'p Expr) -> Result<Key> {
        self.eval(expr)?
            .to_key()
            .map_err(|message| RuntimeError::new(expr.span, message))
    }

    fn assign(&mut self, target: &'p Target, op: AssignOp, value: &'p Expr) -> Result<()> {
        let span = target.span;
        // Tout évaluer d'abord : ensuite, on emprunte l'arène en écriture. `None` : `[]`.
        let mut path = Vec::new();
        for step in &target.path {
            path.push(match step {
                Step::Key(expr) => Some(self.key(expr)?),
                Step::Append => None,
            });
        }
        let value = self.eval(value)?;

        if path.is_empty() && op == AssignOp::Set {
            let value = match self.find(&target.variable) {
                Some(slot) => keep_type(&target.variable, &self.arena[slot], value, span)?,
                None => value,
            };
            self.declare(&target.variable, value);
            return Ok(());
        }

        // Profondeur atteinte par la variable après l'affectation.
        let mut depth = path.len() + value.depth();
        check_nesting(depth, span)?;
        let slot = self.slot(&target.variable, span)?;
        let last = match op {
            AssignOp::Set => path.pop(),
            _ => None,
        };
        let mut place = &mut self.arena[slot];
        for step in path {
            let array = array_mut(place, span)?;
            array.raise_depth(depth);
            depth -= 1;
            let Some(key) = step else {
                return error(span, "`[]` ne peut être que le dernier index");
            };
            place = match array.get_mut(&key) {
                Some(place) => place,
                None => return error(span, missing_key(&key)),
            };
        }

        let op = match op {
            AssignOp::Set => {
                let array = array_mut(place, span)?;
                match last.flatten() {
                    Some(key) => array.insert(key, value),
                    None if array.push(value) => {}
                    None => return error(span, "plus de clé entière disponible"),
                }
                return Ok(());
            }
            AssignOp::Concat => {
                if let Value::Str(text) = place {
                    // Ajout sur place : pas de copie de la chaîne à chaque tour de boucle.
                    let suffix = value
                        .to_text()
                        .map_err(|message| RuntimeError::new(span, message))?;
                    Rc::make_mut(text).push(&suffix);
                    return Ok(());
                }
                BinaryOp::Concat
            }
            AssignOp::Add => BinaryOp::Add,
            AssignOp::Sub => BinaryOp::Sub,
        };
        let result =
            binary(op, place, &value).map_err(|message| RuntimeError::new(span, message))?;
        *place = keep_type(&target.variable, place, result, span)?;
        Ok(())
    }

    // --- Expressions ------------------------------------------------------------

    fn eval(&mut self, expr: &'p Expr) -> Result<Value> {
        match self.eval_optional(expr)? {
            Some(value) => Ok(value),
            None => error(expr.span, "cette fonction ne renvoie pas de valeur"),
        }
    }

    /// Comme `eval`, mais `None` si l'expression est l'appel d'une fonction sans retour.
    fn eval_optional(&mut self, expr: &'p Expr) -> Result<Option<Value>> {
        self.nested(expr.span, |i| i.eval_kind(expr))
    }

    fn eval_kind(&mut self, expr: &'p Expr) -> Result<Option<Value>> {
        let span = expr.span;
        Ok(Some(match &expr.kind {
            ExprKind::Int(value) => Value::Int(*value),
            ExprKind::Float(value) => Value::Float(*value),
            ExprKind::Bool(value) => Value::Bool(*value),
            ExprKind::None => Value::none(),
            ExprKind::Some(inner) => {
                let value = Value::some(self.eval(inner)?);
                check_nesting(value.depth(), span)?;
                value
            }
            ExprKind::Str(pieces) => {
                let mut text = Text::default();
                for piece in pieces {
                    match piece {
                        StrPiece::Lit(lit) => text.push(&Text::trusted(lit.as_str())),
                        StrPiece::Expr(expr) => text.push(&self.text(expr)?),
                    }
                }
                Value::text(text)
            }
            ExprKind::Array(items) => {
                let mut array = Array::new();
                for (key, value) in items {
                    let key = match key {
                        Some(key) => Some(self.key(key)?),
                        None => None,
                    };
                    let value = self.eval(value)?;
                    match key {
                        Some(key) => array.insert(key, value),
                        None if array.push(value) => {}
                        None => return error(span, "plus de clé entière disponible"),
                    }
                }
                check_nesting(array.depth(), span)?;
                Value::array(array)
            }
            ExprKind::Variable(name) => self.arena[self.slot(name, span)?].clone(),
            ExprKind::Index(..) => match self.lookup(expr)? {
                Ok(value) => value,
                Err(key) => return error(span, format!("{} (prévois `??`)", missing_key(&key))),
            },
            ExprKind::Call(name, args) => {
                let args = self.eval_all(args)?;
                return self.call(name, args, span);
            }
            ExprKind::CallValue(callee, args) => {
                let callee = self.eval(callee)?;
                let Value::Function(name) = callee else {
                    return error(
                        span,
                        format!(
                            "impossible d'appeler une valeur de type {}",
                            callee.type_name()
                        ),
                    );
                };
                let args = self.eval_all(args)?;
                return self.call(&name, args, span);
            }
            ExprKind::FunctionRef(name) => {
                if !self.functions.contains_key(name.as_str()) && !builtins::exists(name) {
                    return error(span, unknown_function(name));
                }
                Value::Function(Rc::new(name.clone()))
            }
            ExprKind::Unary(op, operand) => match (op, self.eval(operand)?) {
                (UnaryOp::Not, Value::Bool(value)) => Value::Bool(!value),
                (UnaryOp::Neg, Value::Float(value)) => Value::Float(-value),
                (UnaryOp::Neg, Value::Int(value)) => match value.checked_neg() {
                    Some(value) => Value::Int(value),
                    None => return error(span, OVERFLOW),
                },
                (op, value) => {
                    let symbol = if *op == UnaryOp::Not { "!" } else { "-" };
                    return error(
                        span,
                        format!("`{symbol}` ne s'applique pas à {}", value.type_name()),
                    );
                }
            },
            // `&&` et `||` n'évaluent leur droite que si c'est nécessaire.
            ExprKind::Binary(BinaryOp::And, a, b) => {
                Value::Bool(self.condition(a)? && self.condition(b)?)
            }
            ExprKind::Binary(BinaryOp::Or, a, b) => {
                Value::Bool(self.condition(a)? || self.condition(b)?)
            }
            ExprKind::Binary(op, a, b) => {
                let a = self.eval(a)?;
                let b = self.eval(b)?;
                binary(*op, &a, &b).map_err(|message| RuntimeError::new(span, message))?
            }
            ExprKind::Coalesce(left, right) => match self.coalesce_left(left)? {
                Some(value) => value,
                None => self.eval(right)?,
            },
            ExprKind::OrFail(inner, message) => {
                let cause = match self.eval_optional(inner) {
                    Ok(Some(Value::Option(Some(value)))) => {
                        return Ok(Some(value.as_ref().clone()));
                    }
                    Ok(Some(Value::Option(None))) => None,
                    Ok(value) => return Ok(value),
                    Err(cause) => Some(Box::new(cause)),
                };
                let message = self.text(message)?;
                return Err(RuntimeError {
                    message: message.to_string(),
                    span,
                    file: None,
                    cause,
                });
            }
        }))
    }

    /// Le côté gauche de `??`. `None` : absent, il faut prendre le côté droit.
    ///
    /// Deux absences possibles : une clé qui manque dans un tableau, ou une Option à `None`.
    /// Tout le reste ne peut pas être absent : `??` y serait une erreur de raisonnement.
    fn coalesce_left(&mut self, left: &'p Expr) -> Result<Option<Value>> {
        let is_index = matches!(left.kind, ExprKind::Index(..));
        let value = if is_index {
            match self.lookup(left)? {
                Ok(value) => value,
                Err(_) => return Ok(None),
            }
        } else {
            self.eval(left)?
        };
        match value {
            Value::Option(value) => Ok(value.map(|value| value.as_ref().clone())),
            value if is_index => Ok(Some(value)),
            value => error(
                left.span,
                format!(
                    "`??` est inutile ici : cette valeur est de type {}, elle ne peut pas être absente",
                    value.type_name()
                ),
            ),
        }
    }

    /// Lit `a[b]`. `Ok(Err(clé))` : la clé n'existe pas, à n'importe quel niveau de `a[b][c]`.
    fn lookup(&mut self, expr: &'p Expr) -> Result<std::result::Result<Value, Key>> {
        let ExprKind::Index(array, key) = &expr.kind else {
            return Ok(Ok(self.eval(expr)?));
        };
        let array = match self.nested(expr.span, |i| i.lookup(array))? {
            Ok(value) => value,
            Err(key) => return Ok(Err(key)),
        };
        let key = self.key(key)?;
        let Value::Array(array) = array else {
            return error(
                expr.span,
                format!(
                    "`[...]` s'applique à un tableau, pas à {}",
                    array.type_name()
                ),
            );
        };
        Ok(array.get(&key).cloned().ok_or(key))
    }

    // --- Appels -----------------------------------------------------------------

    fn eval_all(&mut self, exprs: &'p [Expr]) -> Result<Vec<Value>> {
        exprs.iter().map(|expr| self.eval(expr)).collect()
    }

    fn call(&mut self, name: &str, args: Vec<Value>, span: Span) -> Result<Option<Value>> {
        // `copied` : on sort la référence `&'p Function`, sans garder d'emprunt sur `self`.
        let Some(function) = self.functions.get(name).copied() else {
            if !builtins::exists(name) {
                return error(span, unknown_function(name));
            }
            return builtins::call(name, &args, &mut self.response, self.database)
                .map_err(|message| RuntimeError::new(span, message));
        };
        let required = function.params.iter().filter(|p| p.default.is_none());
        if args.len() < required.count() || args.len() > function.params.len() {
            return error(
                span,
                format!(
                    "`{name}` attend {} argument(s), reçu {}",
                    function.params.len(),
                    args.len()
                ),
            );
        }

        let new_frame = Frame {
            file: function.file,
            base: self.arena.len(),
            slots: HashMap::new(),
        };
        let caller_file = self.frame.file;
        let caller = std::mem::replace(&mut self.frame, new_frame);
        let result = self
            .call_body(function, args, span, caller_file)
            .map_err(|err| err.in_file(function.file));
        self.arena.truncate(self.frame.base);
        self.frame = caller;
        result
    }

    /// Le corps d'un appel, une fois le nouveau `Frame` en place.
    fn call_body(
        &mut self,
        function: &'p Function,
        args: Vec<Value>,
        span: Span,
        caller_file: usize,
    ) -> Result<Option<Value>> {
        let name = &function.name;
        let mut args = args.into_iter();
        for param in &function.params {
            let value = match (args.next(), &param.default) {
                (Some(value), _) => value,
                (None, Some(default)) => self.eval(default)?,
                (None, None) => return error(span, format!("`{name}` : argument manquant")),
            };
            let value = self.convert(value, &param.ty).map_err(|found| {
                RuntimeError::new(
                    span,
                    format!(
                        "`{name}` : `${}` doit être de type {}, reçu {found}",
                        param.name, param.ty
                    ),
                )
                .in_file(caller_file) // l'argument fautif est chez l'appelant
            })?;
            self.declare(&param.name, value);
        }

        let flow = match (self.block(&function.body), &function.catch) {
            (Err(err), Some(catch)) => {
                let err = err.in_file(function.file);
                self.declare(&catch.variable, error_value(&err, self.program));
                self.block(&catch.body)?
            }
            (result, _) => result?,
        };

        match (flow, &function.return_type) {
            (Flow::Return(Some(value)), Some(ty)) => match self.convert(value, ty) {
                Ok(value) => Ok(Some(value)),
                Err(found) => error(
                    function.span,
                    format!("`{name}` doit renvoyer {ty}, pas {found}"),
                ),
            },
            (_, Some(ty)) => error(
                function.span,
                format!("`{name}` se termine sans `return`, mais doit renvoyer {ty}"),
            ),
            (_, None) => Ok(None),
        }
    }

    /// Vérifie que `value` est du type `ty`. Seule conversion automatique : int vers float.
    /// `Err` contient le type trouvé.
    fn convert(&self, value: Value, ty: &Type) -> std::result::Result<Value, String> {
        match (value, ty) {
            (Value::Int(value), Type::Float) => Ok(Value::Float(value as f64)),
            (value @ Value::Int(_), Type::Int)
            | (value @ Value::Float(_), Type::Float)
            | (value @ Value::Str(_), Type::String)
            | (value @ Value::Bool(_), Type::Bool)
            | (value @ Value::Array(_), Type::Array)
            | (value @ Value::Option(None), Type::Option(_)) => Ok(value),
            (Value::Option(Some(inner)), Type::Option(ty)) => self
                .convert(inner.as_ref().clone(), ty)
                .map(Value::some)
                .map_err(|found| format!("Option<{found}>")),
            (Value::Function(name), Type::Fn(params, result)) => {
                // Les fonctions natives n'ont pas de signature déclarée : vérifiées à l'appel.
                if let Some(function) = self.functions.get(name.as_str()) {
                    let same = function.params.iter().map(|p| &p.ty).eq(params)
                        && function.return_type.as_ref() == result.as_deref();
                    if !same {
                        let found = Type::Fn(
                            function.params.iter().map(|p| p.ty.clone()).collect(),
                            function.return_type.clone().map(Box::new),
                        );
                        return Err(found.to_string());
                    }
                }
                Ok(Value::Function(name))
            }
            (value, Type::Option(_)) => {
                Err(format!("{} (il manque `Some(...)` ?)", value.type_name()))
            }
            (value, _) => Err(value.type_name().to_string()),
        }
    }
}

const OVERFLOW: &str = "résultat trop grand pour un int";

fn check_nesting(depth: usize, span: Span) -> Result<()> {
    if depth > MAX_NESTING {
        return error(span, "tableaux ou Options trop imbriqués");
    }
    Ok(())
}

fn unknown_function(name: &str) -> String {
    format!("la fonction `{name}` n'existe pas")
}

fn missing_key(key: &Key) -> String {
    format!("la clé {key} n'existe pas dans le tableau")
}

/// La valeur reçue par `catch $e` : `['message' => ..., 'file' => ..., 'line' => ..., 'cause' => Option]`.
fn error_value(err: &RuntimeError, program: &Program) -> Value {
    let mut array = Array::new();
    let mut set = |key: &str, value| array.insert(Key::Str(Text::trusted(key)), value);
    // Un message peut citer une donnée du visiteur : jamais de confiance.
    let message = |err: &RuntimeError| Value::text(Text::untrusted(err.message.as_str()));
    set("message", message(err));
    let file = err.file.and_then(|file| program.files.get(file));
    set("file", Value::str(file.map_or("", |file| &file.name)));
    set("line", Value::Int(err.span.line as i64));
    set(
        "cause",
        match &err.cause {
            Some(cause) => Value::some(message(cause)),
            None => Value::none(),
        },
    );
    Value::array(array)
}

/// Accès en écriture à un tableau, en le copiant s'il est partagé.
fn array_mut(place: &mut Value, span: Span) -> Result<&mut Array> {
    match place {
        Value::Array(array) => Ok(Rc::make_mut(array)),
        other => error(
            span,
            format!(
                "`[...]` s'applique à un tableau, pas à {}",
                other.type_name()
            ),
        ),
    }
}

/// Une variable garde le type de sa première valeur (un int peut devenir float si besoin).
fn keep_type(name: &str, old: &Value, new: Value, span: Span) -> Result<Value> {
    match (old, new) {
        (Value::Float(_), Value::Int(new)) => Ok(Value::Float(new as f64)),
        (old, new) if old.type_name() == new.type_name() => Ok(new),
        (old, new) => error(
            span,
            format!(
                "`${name}` contient un {}, impossible d'y mettre un {}",
                old.type_name(),
                new.type_name()
            ),
        ),
    }
}

fn binary(op: BinaryOp, a: &Value, b: &Value) -> std::result::Result<Value, String> {
    match op {
        BinaryOp::Concat => {
            let mut text = a.to_text()?;
            text.push(&b.to_text()?);
            return Ok(Value::text(text));
        }
        BinaryOp::Eq => return a.equals(b).map(Value::Bool),
        BinaryOp::NotEq => return a.equals(b).map(|equal| Value::Bool(!equal)),
        _ => {}
    }
    let result = match (a, b) {
        (Value::Int(a), Value::Int(b)) => int_op(op, *a, *b)?,
        (Value::Float(a), Value::Float(b)) => float_op(op, *a, *b)?,
        (Value::Int(a), Value::Float(b)) => float_op(op, *a as f64, *b)?,
        (Value::Float(a), Value::Int(b)) => float_op(op, *a, *b as f64)?,
        (Value::Str(a), Value::Str(b)) => compare(op, a.partial_cmp(b)),
        _ => None,
    };
    result.ok_or_else(|| {
        let hint = match (op, a, b) {
            (BinaryOp::Add, Value::Str(_), _) | (BinaryOp::Add, _, Value::Str(_)) => {
                " (pour assembler des textes : `.`)"
            }
            _ => "",
        };
        format!(
            "`{}` ne s'applique pas à {} et {}{hint}",
            op.symbol(),
            a.type_name(),
            b.type_name()
        )
    })
}

/// `Ok(None)` : l'opérateur n'existe pas pour ce type.
fn int_op(op: BinaryOp, a: i64, b: i64) -> std::result::Result<Option<Value>, String> {
    let result = match op {
        BinaryOp::Add => a.checked_add(b),
        BinaryOp::Sub => a.checked_sub(b),
        BinaryOp::Mul => a.checked_mul(b),
        // `/` donne toujours un float ; `intdiv` pour une division entière.
        BinaryOp::Div => return float_op(op, a as f64, b as f64),
        BinaryOp::Rem if b == 0 => return Err("division par zéro".to_string()),
        // `wrapping` : seul cas limite, `i64::MIN % -1`, qui vaut bien 0.
        BinaryOp::Rem => Some(a.wrapping_rem(b)),
        _ => return Ok(compare(op, Some(a.cmp(&b)))),
    };
    match result {
        Some(value) => Ok(Some(Value::Int(value))),
        None => Err(OVERFLOW.to_string()),
    }
}

fn float_op(op: BinaryOp, a: f64, b: f64) -> std::result::Result<Option<Value>, String> {
    Ok(Some(Value::Float(match op {
        BinaryOp::Add => a + b,
        BinaryOp::Sub => a - b,
        BinaryOp::Mul => a * b,
        BinaryOp::Div if b == 0.0 => return Err("division par zéro".to_string()),
        BinaryOp::Div => a / b,
        BinaryOp::Rem => return Ok(None),
        _ => return Ok(compare(op, a.partial_cmp(&b))),
    })))
}

/// `ordering` vaut `None` quand un `NaN` est en jeu : toute comparaison est alors fausse.
fn compare(op: BinaryOp, ordering: Option<Ordering>) -> Option<Value> {
    Some(Value::Bool(match op {
        BinaryOp::Lt => ordering.is_some_and(Ordering::is_lt),
        BinaryOp::LtEq => ordering.is_some_and(Ordering::is_le),
        BinaryOp::Gt => ordering.is_some_and(Ordering::is_gt),
        BinaryOp::GtEq => ordering.is_some_and(Ordering::is_ge),
        _ => return None,
    }))
}
