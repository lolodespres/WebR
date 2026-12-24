//! Parser écrit à la main, par **descente récursive** : une méthode par construction du
//! langage. Les priorités des opérateurs sont gérées par [`Parser::binary`]
//! (« precedence climbing »).
//!
//! Priorités, de la plus faible à la plus forte (les mêmes qu'en PHP 8) :
//! `or fail`, `??`, `||`, `&&`, `== !=`, `< <= > >=`, `.`, `+ -`, `* / %`, `! -` (unaires).

use std::fmt;

use webru_lexer::{LexError, Span, StrPart, Token, TokenKind, tokenize};

use crate::ast::*;

/// Imbrication maximale (parenthèses, blocs…) : au-delà, une erreur propre plutôt qu'un
/// débordement de pile.
const MAX_DEPTH: usize = 100;

/// Erreur de syntaxe (ou de découpage) : message + position.
#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub message: String,
    pub span: Span,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ligne {}, colonne {} : {}",
            self.span.line, self.span.col, self.message
        )
    }
}

impl std::error::Error for ParseError {}

/// Permet à `?` de convertir une erreur du lexer.
impl From<LexError> for ParseError {
    fn from(err: LexError) -> Self {
        ParseError {
            message: err.message,
            span: err.span,
        }
    }
}

type Result<T> = std::result::Result<T, ParseError>;

/// Analyse un script complet.
pub fn parse(source: &str) -> Result<Program> {
    Parser::new(tokenize(source)?, 0).program()
}

fn error<T>(span: Span, message: impl Into<String>) -> Result<T> {
    Err(ParseError {
        message: message.into(),
        span,
    })
}

/// Ce qu'on sait de la fonction en cours d'analyse, pour vérifier les `return`.
#[derive(Clone, Copy, PartialEq)]
enum Context {
    /// Hors de toute fonction.
    Script,
    /// Dans une fonction ; `returns` : elle déclare un type de retour.
    Function { returns: bool },
}

struct Parser {
    /// Se termine toujours par `Eof`.
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
    loops: usize,
    context: Context,
}

impl Parser {
    fn new(tokens: Vec<Token>, depth: usize) -> Self {
        Parser {
            tokens,
            pos: 0,
            depth,
            loops: 0,
            context: Context::Script,
        }
    }

    // --- Outils de base ---------------------------------------------------------

    fn peek(&self) -> &TokenKind {
        self.peek_at(0)
    }

    /// Le jeton situé `offset` places plus loin (`Eof` si on dépasse la fin).
    fn peek_at(&self, offset: usize) -> &TokenKind {
        self.tokens
            .get(self.pos + offset)
            .map_or(&TokenKind::Eof, |token| &token.kind)
    }

    fn span(&self) -> Span {
        self.tokens[self.pos].span
    }

    /// Passe au jeton suivant, sans jamais dépasser `Eof`.
    fn advance(&mut self) {
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        let found = self.peek() == kind;
        if found {
            self.advance();
        }
        found
    }

    fn expect(&mut self, kind: &TokenKind) -> Result<()> {
        if self.eat(kind) {
            Ok(())
        } else {
            self.unexpected(&kind.to_string())
        }
    }

    fn unexpected<T>(&self, expected: &str) -> Result<T> {
        error(
            self.span(),
            format!("{expected} attendu, trouvé : {}", self.peek()),
        )
    }

    /// Vrai si le jeton est ce nom. `catch`, `or` et `fail` ne sont pas réservés : ils n'ont
    /// un sens spécial qu'à leur place.
    fn is_word(&self, offset: usize, word: &str) -> bool {
        matches!(self.peek_at(offset), TokenKind::Ident(name) if name == word)
    }

    fn ident(&mut self, expected: &str) -> Result<String> {
        let TokenKind::Ident(name) = self.peek() else {
            return self.unexpected(expected);
        };
        let name = name.clone();
        self.advance();
        Ok(name)
    }

    fn variable(&mut self) -> Result<String> {
        let TokenKind::Variable(name) = self.peek() else {
            return self.unexpected("une variable");
        };
        let name = name.clone();
        self.advance();
        Ok(name)
    }

    /// Le nom d'une nouvelle variable : tout sauf une superglobale, qu'elle écraserait.
    fn new_variable(&mut self) -> Result<String> {
        let span = self.span();
        let name = self.variable()?;
        if SUPERGLOBALS.contains(&name.as_str()) {
            return error(
                span,
                format!("`${name}` est réservé par webRu : choisis un autre nom"),
            );
        }
        Ok(name)
    }

    /// Exécute `parse` un niveau d'imbrication plus bas.
    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth >= MAX_DEPTH {
            return error(self.span(), "code trop imbriqué");
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    /// Une suite d'éléments séparés par des virgules (virgule finale permise), jusqu'à `end`.
    fn list<T>(
        &mut self,
        end: &TokenKind,
        mut item: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<T>> {
        let mut items = Vec::new();
        while !self.eat(end) {
            items.push(item(self)?);
            if !self.eat(&TokenKind::Comma) {
                self.expect(end)?;
                break;
            }
        }
        Ok(items)
    }

    // --- Script et fonctions ----------------------------------------------------

    fn program(mut self) -> Result<Program> {
        let mut functions: Vec<Function> = Vec::new();
        let mut uses = Vec::new();
        let mut body = Vec::new();
        while *self.peek() != TokenKind::Eof {
            if self.eat(&TokenKind::Newline) {
                continue;
            }
            // `fn` suivi d'un nom : une déclaration.
            if *self.peek() == TokenKind::Fn {
                let function = self.function()?;
                if functions.iter().any(|f| f.name == function.name) {
                    return error(
                        function.span,
                        format!("la fonction `{}` est déjà déclarée", function.name),
                    );
                }
                functions.push(function);
            } else if self.is_use() {
                uses.push(self.use_path()?);
            } else {
                body.push(self.statement()?);
            }
            self.end_of_statement()?;
        }
        Ok(Program {
            files: Vec::new(),
            uses,
            functions,
            body,
        })
    }

    /// `use` suivi d'une chaîne. Comme `catch`, ce n'est pas un mot réservé.
    fn is_use(&self) -> bool {
        self.is_word(0, "use") && matches!(self.peek_at(1), TokenKind::Str(_))
    }

    /// Le chemin est un texte fixe : on sait quels fichiers forment un site sans l'exécuter, et un
    /// visiteur ne peut jamais choisir le fichier chargé.
    fn use_path(&mut self) -> Result<(String, Span)> {
        self.advance();
        let span = self.span();
        let path = match self.peek() {
            TokenKind::Str(parts) => match parts.as_slice() {
                [StrPart::Lit(path)] => path.clone(),
                _ => return error(span, "`use` attend un texte fixe, sans variable"),
            },
            _ => return self.unexpected("un chemin"),
        };
        self.advance();
        Ok((path, span))
    }

    fn function(&mut self) -> Result<Function> {
        self.expect(&TokenKind::Fn)?;
        let span = self.span();
        let name = self.ident("un nom de fonction")?;
        self.expect(&TokenKind::LParen)?;
        let mut params: Vec<Param> = Vec::new();
        // Pas de `self.list` : chaque paramètre est comparé aux précédents.
        while !self.eat(&TokenKind::RParen) {
            let param_span = self.span();
            let ty = self.ty()?;
            let name = self.new_variable()?;
            if params.iter().any(|p| p.name == name) {
                return error(param_span, format!("paramètre `${name}` en double"));
            }
            let default = if self.eat(&TokenKind::Assign) {
                Some(self.expr()?)
            } else {
                None
            };
            if default.is_none() && params.last().is_some_and(|p| p.default.is_some()) {
                return error(
                    param_span,
                    format!("`${name}` doit avoir une valeur par défaut, comme le précédent"),
                );
            }
            params.push(Param { name, ty, default });
            if !self.eat(&TokenKind::Comma) {
                self.expect(&TokenKind::RParen)?;
                break;
            }
        }
        let return_type = if self.eat(&TokenKind::Colon) {
            Some(self.ty()?)
        } else {
            None
        };

        self.context = Context::Function {
            returns: return_type.is_some(),
        };
        let body = self.block()?;
        if *self.peek() == TokenKind::Newline && self.is_word(1, "catch") {
            self.advance();
        }
        let catch = if self.is_word(0, "catch") {
            self.advance();
            let variable = self.new_variable()?;
            let body = self.block()?;
            Some(Catch { variable, body })
        } else {
            None
        };
        self.context = Context::Script;

        Ok(Function {
            file: 0,
            name,
            params,
            return_type,
            body,
            catch,
            span,
        })
    }

    fn ty(&mut self) -> Result<Type> {
        self.nested(Self::ty_inner)
    }

    fn ty_inner(&mut self) -> Result<Type> {
        let span = self.span();
        if self.eat(&TokenKind::Fn) {
            self.expect(&TokenKind::LParen)?;
            let params = self.list(&TokenKind::RParen, Self::ty)?;
            let result = if self.eat(&TokenKind::Colon) {
                Some(Box::new(self.ty()?))
            } else {
                None
            };
            return Ok(Type::Fn(params, result));
        }
        let name = self.ident("un type")?;
        match name.as_str() {
            "int" => Ok(Type::Int),
            "float" => Ok(Type::Float),
            "string" => Ok(Type::String),
            "bool" => Ok(Type::Bool),
            "array" => Ok(Type::Array),
            "Option" => {
                self.expect(&TokenKind::Lt)?;
                let inner = self.ty()?;
                self.expect(&TokenKind::Gt)?;
                Ok(Type::Option(Box::new(inner)))
            }
            _ => error(
                span,
                format!(
                    "type inconnu : `{name}` (types : int, float, string, bool, array, Option<T>, fn(T): T)"
                ),
            ),
        }
    }

    // --- Instructions -----------------------------------------------------------

    /// Une instruction se termine par un retour à la ligne, un `}` ou la fin du fichier.
    fn end_of_statement(&mut self) -> Result<()> {
        match self.peek() {
            TokenKind::Eof | TokenKind::RBrace => Ok(()),
            TokenKind::Newline => {
                self.advance();
                Ok(())
            }
            _ => self.unexpected("retour à la ligne"),
        }
    }

    fn block(&mut self) -> Result<Block> {
        self.nested(|p| {
            let start = p.span();
            p.expect(&TokenKind::LBrace)?;
            let mut body = Vec::new();
            loop {
                match p.peek() {
                    TokenKind::RBrace => {
                        p.advance();
                        return Ok(body);
                    }
                    TokenKind::Eof => return error(start, "bloc `{` jamais fermé"),
                    TokenKind::Newline => p.advance(),
                    _ => {
                        body.push(p.statement()?);
                        p.end_of_statement()?;
                    }
                }
            }
        })
    }

    fn loop_block(&mut self) -> Result<Block> {
        self.loops += 1;
        let body = self.block();
        self.loops -= 1;
        body
    }

    fn statement(&mut self) -> Result<Stmt> {
        let span = self.span();
        let kind = match self.peek() {
            TokenKind::Fn => {
                return error(
                    span,
                    "une fonction se déclare au premier niveau du script, pas dans un bloc",
                );
            }
            TokenKind::Ident(_) if self.is_use() => {
                return error(
                    span,
                    "`use` s'écrit au premier niveau du script, pas dans un bloc",
                );
            }
            TokenKind::Echo => {
                self.advance();
                let mut values = vec![self.expr()?];
                while self.eat(&TokenKind::Comma) {
                    values.push(self.expr()?);
                }
                StmtKind::Echo(values)
            }
            TokenKind::If => self.if_statement()?,
            TokenKind::While => {
                self.advance();
                let condition = self.expr()?;
                let body = self.loop_block()?;
                StmtKind::While { condition, body }
            }
            TokenKind::Foreach => self.foreach_statement()?,
            word @ (TokenKind::Break | TokenKind::Continue) => {
                if self.loops == 0 {
                    return error(span, format!("{word} en dehors d'une boucle"));
                }
                let kind = if *word == TokenKind::Break {
                    StmtKind::Break
                } else {
                    StmtKind::Continue
                };
                self.advance();
                kind
            }
            TokenKind::Return => self.return_statement()?,
            TokenKind::Variable(_) => match self.assignment()? {
                Some(kind) => kind,
                None => StmtKind::Expr(self.expr()?),
            },
            _ => StmtKind::Expr(self.expr()?),
        };
        Ok(Stmt { kind, span })
    }

    fn if_statement(&mut self) -> Result<StmtKind> {
        self.advance();
        let condition = self.expr()?;
        let mut branches = vec![(condition, self.block()?)];
        let mut otherwise = None;
        loop {
            // Le `else` peut être sur la ligne qui suit le `}`.
            if *self.peek() == TokenKind::Newline
                && matches!(self.peek_at(1), TokenKind::Else | TokenKind::ElseIf)
            {
                self.advance();
            }
            let is_elseif = if self.eat(&TokenKind::ElseIf) {
                true
            } else if self.eat(&TokenKind::Else) {
                self.eat(&TokenKind::If)
            } else {
                break;
            };
            if !is_elseif {
                otherwise = Some(self.block()?);
                break;
            }
            let condition = self.expr()?;
            branches.push((condition, self.block()?));
        }
        Ok(StmtKind::If {
            branches,
            otherwise,
        })
    }

    /// `foreach $a as $v { }`, avec ou sans clé, avec ou sans parenthèses comme en PHP.
    fn foreach_statement(&mut self) -> Result<StmtKind> {
        self.advance();
        let start = self.pos;
        let mut parens = self.eat(&TokenKind::LParen);
        let mut array = self.expr()?;
        if parens && *self.peek() != TokenKind::As {
            // La parenthèse faisait partie de l'expression : `foreach ($a) as $v`.
            self.pos = start;
            parens = false;
            array = self.expr()?;
        }
        self.expect(&TokenKind::As)?;
        let mut value = self.new_variable()?;
        let mut key = None;
        if self.eat(&TokenKind::FatArrow) {
            key = Some(value);
            value = self.new_variable()?;
        }
        if parens {
            self.expect(&TokenKind::RParen)?;
        }
        let body = self.loop_block()?;
        Ok(StmtKind::Foreach {
            array,
            key,
            value,
            body,
        })
    }

    fn return_statement(&mut self) -> Result<StmtKind> {
        self.advance();
        let span = self.span();
        let has_value = !matches!(
            self.peek(),
            TokenKind::Newline | TokenKind::RBrace | TokenKind::Eof
        );
        match (self.context, has_value) {
            (Context::Function { returns: true }, true) => Ok(StmtKind::Return(Some(self.expr()?))),
            (Context::Function { returns: true }, false) => error(
                span,
                "`return` doit renvoyer une valeur dans cette fonction",
            ),
            (Context::Function { returns: false }, true) => error(
                span,
                "cette fonction ne déclare pas de type de retour (exemple : `fn f(): int`)",
            ),
            (Context::Script, true) => {
                error(span, "`return` hors d'une fonction ne prend pas de valeur")
            }
            (_, false) => Ok(StmtKind::Return(None)),
        }
    }

    /// Essaie de lire une affectation. Si ce n'en est pas une, revient au point de départ et
    /// renvoie `None`.
    fn assignment(&mut self) -> Result<Option<StmtKind>> {
        let start = self.pos;
        let span = self.span();
        let variable = self.variable()?;
        let mut path = Vec::new();
        while self.eat(&TokenKind::LBracket) {
            if self.eat(&TokenKind::RBracket) {
                path.push(Step::Append);
            } else {
                path.push(Step::Key(self.expr()?));
                self.expect(&TokenKind::RBracket)?;
            }
        }
        let op = match self.peek() {
            TokenKind::Assign => AssignOp::Set,
            TokenKind::PlusAssign => AssignOp::Add,
            TokenKind::MinusAssign => AssignOp::Sub,
            TokenKind::DotAssign => AssignOp::Concat,
            _ => {
                self.pos = start;
                return Ok(None);
            }
        };
        if op != AssignOp::Set && path.contains(&Step::Append) {
            return error(span, "`[]` ajoute un élément : seul `=` est possible");
        }
        self.advance();
        let value = self.expr()?;
        Ok(Some(StmtKind::Assign {
            target: Target {
                variable,
                path,
                span,
            },
            op,
            value,
        }))
    }

    // --- Expressions ------------------------------------------------------------

    fn expr(&mut self) -> Result<Expr> {
        self.nested(|p| {
            let mut expr = p.coalesce()?;
            while p.is_word(0, "or") && p.is_word(1, "fail") {
                p.advance();
                p.advance();
                let message = p.coalesce()?;
                let span = expr.span;
                expr = Expr {
                    kind: ExprKind::OrFail(Box::new(expr), Box::new(message)),
                    span,
                };
            }
            Ok(expr)
        })
    }

    /// `a ?? b ?? c` se lit `a ?? (b ?? c)`.
    fn coalesce(&mut self) -> Result<Expr> {
        let left = self.binary(1)?;
        if !self.eat(&TokenKind::QuestionQuestion) {
            return Ok(left);
        }
        let right = self.nested(Self::coalesce)?;
        let span = left.span;
        Ok(Expr {
            kind: ExprKind::Coalesce(Box::new(left), Box::new(right)),
            span,
        })
    }

    /// L'opérateur binaire courant et sa priorité.
    fn binary_op(&self) -> Option<(BinaryOp, u8)> {
        Some(match self.peek() {
            TokenKind::OrOr => (BinaryOp::Or, 1),
            TokenKind::AndAnd => (BinaryOp::And, 2),
            TokenKind::EqEq => (BinaryOp::Eq, 3),
            TokenKind::NotEq => (BinaryOp::NotEq, 3),
            TokenKind::Lt => (BinaryOp::Lt, 4),
            TokenKind::LtEq => (BinaryOp::LtEq, 4),
            TokenKind::Gt => (BinaryOp::Gt, 4),
            TokenKind::GtEq => (BinaryOp::GtEq, 4),
            TokenKind::Dot => (BinaryOp::Concat, 5),
            TokenKind::Plus => (BinaryOp::Add, 6),
            TokenKind::Minus => (BinaryOp::Sub, 6),
            TokenKind::Star => (BinaryOp::Mul, 7),
            TokenKind::Slash => (BinaryOp::Div, 7),
            TokenKind::Percent => (BinaryOp::Rem, 7),
            _ => return None,
        })
    }

    /// Lit une suite d'opérations dont la priorité est au moins `min`. L'opérande de droite
    /// n'accepte que des opérateurs **plus** prioritaires : `1 - 2 - 3` donne `(1 - 2) - 3`.
    fn binary(&mut self, min: u8) -> Result<Expr> {
        let mut left = self.unary()?;
        let mut previous = None;
        while let Some((op, priority)) = self.binary_op() {
            if priority < min {
                break;
            }
            // `1 < $x < 5` n'a pas le sens qu'on croit : interdit, comme en PHP.
            if previous == Some(priority) && matches!(priority, 3 | 4) {
                return error(
                    self.span(),
                    "les comparaisons ne s'enchaînent pas : utilise `&&`",
                );
            }
            previous = Some(priority);
            let span = self.span();
            self.advance();
            let right = self.binary(priority + 1)?;
            left = Expr {
                kind: ExprKind::Binary(op, Box::new(left), Box::new(right)),
                span,
            };
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr> {
        let span = self.span();
        let op = match self.peek() {
            TokenKind::Minus => UnaryOp::Neg,
            TokenKind::Bang => UnaryOp::Not,
            _ => return self.postfix(),
        };
        self.advance();
        let operand = self.nested(Self::unary)?;
        Ok(Expr {
            kind: ExprKind::Unary(op, Box::new(operand)),
            span,
        })
    }

    /// Une valeur suivie d'index `[...]` ou d'appels `(...)`.
    fn postfix(&mut self) -> Result<Expr> {
        let mut expr = self.primary()?;
        loop {
            let span = self.span();
            let kind = match self.peek() {
                TokenKind::LBracket => {
                    self.advance();
                    let key = self.expr()?;
                    self.expect(&TokenKind::RBracket)?;
                    ExprKind::Index(Box::new(expr), Box::new(key))
                }
                TokenKind::LParen => {
                    self.advance();
                    let args = self.list(&TokenKind::RParen, Self::expr)?;
                    ExprKind::CallValue(Box::new(expr), args)
                }
                TokenKind::Arrow | TokenKind::QuestionArrow | TokenKind::ColonColon => {
                    return error(
                        span,
                        format!("{} : les objets n'existent pas encore", self.peek()),
                    );
                }
                _ => return Ok(expr),
            };
            expr = Expr { kind, span };
        }
    }

    fn primary(&mut self) -> Result<Expr> {
        let span = self.span();
        let kind = match self.peek().clone() {
            TokenKind::Int(value) => ExprKind::Int(value),
            TokenKind::Float(value) => ExprKind::Float(value),
            TokenKind::True => ExprKind::Bool(true),
            TokenKind::False => ExprKind::Bool(false),
            TokenKind::NoneKw => ExprKind::None,
            TokenKind::Variable(name) => ExprKind::Variable(name),
            TokenKind::Str(parts) => ExprKind::Str(self.string_pieces(parts, span)?),
            TokenKind::LParen => {
                self.advance();
                let inner = self.expr()?;
                self.expect(&TokenKind::RParen)?;
                return Ok(inner);
            }
            TokenKind::SomeKw => {
                self.advance();
                self.expect(&TokenKind::LParen)?;
                let inner = self.expr()?;
                self.expect(&TokenKind::RParen)?;
                return Ok(Expr {
                    kind: ExprKind::Some(Box::new(inner)),
                    span,
                });
            }
            TokenKind::LBracket => {
                self.advance();
                let items = self.list(&TokenKind::RBracket, |p| {
                    let first = p.expr()?;
                    if p.eat(&TokenKind::FatArrow) {
                        Ok((Some(first), p.expr()?))
                    } else {
                        Ok((None, first))
                    }
                })?;
                return Ok(Expr {
                    kind: ExprKind::Array(items),
                    span,
                });
            }
            TokenKind::Ident(name) => {
                self.advance();
                return self.call(name, span);
            }
            _ => return self.unexpected("une expression"),
        };
        self.advance();
        Ok(Expr { kind, span })
    }

    /// `nom(args)` ou `nom(...)`. Le nom est déjà consommé.
    fn call(&mut self, name: String, span: Span) -> Result<Expr> {
        if *self.peek() == TokenKind::ColonColon {
            return error(span, "`::` : les classes n'existent pas encore");
        }
        if !self.eat(&TokenKind::LParen) {
            return error(
                span,
                format!("`{name}` seul ne veut rien dire : `${name}` ou `{name}(...)` ?"),
            );
        }
        let is_reference = (0..3).all(|i| *self.peek_at(i) == TokenKind::Dot)
            && *self.peek_at(3) == TokenKind::RParen;
        let kind = if is_reference {
            for _ in 0..4 {
                self.advance();
            }
            ExprKind::FunctionRef(name)
        } else {
            ExprKind::Call(name, self.list(&TokenKind::RParen, Self::expr)?)
        };
        Ok(Expr { kind, span })
    }

    fn string_pieces(&self, parts: Vec<StrPart>, span: Span) -> Result<Vec<StrPiece>> {
        parts
            .into_iter()
            .map(|part| {
                Ok(match part {
                    StrPart::Lit(text) => StrPiece::Lit(text),
                    StrPart::Var(name) => StrPiece::Expr(Expr {
                        kind: ExprKind::Variable(name),
                        span,
                    }),
                    StrPart::Expr(tokens) => {
                        // Un parser à part, sur les seuls jetons de l'interpolation.
                        let mut inner = Parser::new(tokens, self.depth);
                        let expr = inner.expr()?;
                        inner.eat(&TokenKind::Newline);
                        if *inner.peek() != TokenKind::Eof {
                            return inner.unexpected("`}`");
                        }
                        StrPiece::Expr(expr)
                    }
                })
            })
            .collect() // un itérateur de `Result` devient un `Result` de `Vec`
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Réécrit une expression entièrement parenthésée, pour vérifier les priorités.
    fn show(expr: &Expr) -> String {
        match &expr.kind {
            ExprKind::Int(value) => value.to_string(),
            ExprKind::Variable(name) => format!("${name}"),
            ExprKind::Unary(UnaryOp::Neg, e) => format!("(-{})", show(e)),
            ExprKind::Unary(UnaryOp::Not, e) => format!("(!{})", show(e)),
            ExprKind::Binary(op, a, b) => format!("({} {} {})", show(a), op.symbol(), show(b)),
            ExprKind::Coalesce(a, b) => format!("({} ?? {})", show(a), show(b)),
            ExprKind::OrFail(a, b) => format!("({} or fail {})", show(a), show(b)),
            ExprKind::Index(a, b) => format!("{}[{}]", show(a), show(b)),
            other => format!("{other:?}"),
        }
    }

    fn expr(source: &str) -> String {
        let program = parse(source).expect("le parser n'aurait pas dû échouer");
        let StmtKind::Expr(expr) = &program.body[0].kind else {
            panic!("une expression était attendue");
        };
        show(expr)
    }

    fn message(source: &str) -> String {
        parse(source)
            .expect_err("une erreur était attendue")
            .message
    }

    #[test]
    fn priorites() {
        assert_eq!(expr("1 + 2 * 3"), "(1 + (2 * 3))");
        assert_eq!(expr("1 - 2 - 3"), "((1 - 2) - 3)");
        assert_eq!(expr("(1 + 2) * 3"), "((1 + 2) * 3)");
        assert_eq!(expr("1 . 2 + 3"), "(1 . (2 + 3))");
        assert_eq!(expr("$a || $b && $c == 1"), "($a || ($b && ($c == 1)))");
        assert_eq!(expr("!$a && -$b < 1"), "((!$a) && ((-$b) < 1))");
        assert_eq!(expr("$a ?? $b ?? 1 + 1"), "($a ?? ($b ?? (1 + 1)))");
        assert_eq!(expr("$a ?? 1 or fail 2"), "(($a ?? 1) or fail 2)");
        assert_eq!(expr("-$a[1][2]"), "(-$a[1][2])");
    }

    #[test]
    fn comparaisons_non_enchainees() {
        assert!(message("1 < 2 < 3").contains("&&"));
    }

    #[test]
    fn affectations() {
        let program = parse("$a['x'][] = 1").unwrap();
        let StmtKind::Assign { target, op, .. } = &program.body[0].kind else {
            panic!("une affectation était attendue");
        };
        assert_eq!(target.variable, "a");
        assert_eq!(target.path.len(), 2);
        assert_eq!(*op, AssignOp::Set);
        assert!(message("$a[] += 1").contains("[]"));
        assert!(parse("f() = 1").is_err());
        assert!(parse("if $a = 1 { }").is_err());
    }

    #[test]
    fn fonctions() {
        let program = parse(
            "fn f(int $a, fn(string): Option<int> $g, float $b = 1.5): string {\n return 'x'\n}\ncatch $e {\n return 'y'\n}",
        )
        .unwrap();
        let f = &program.functions[0];
        assert_eq!(f.params[1].ty.to_string(), "fn(string): Option<int>");
        assert!(f.params[2].default.is_some());
        assert_eq!(f.return_type, Some(Type::String));
        assert!(f.catch.is_some());
    }

    #[test]
    fn fonctions_erreurs() {
        assert!(message("fn f() { }\nfn f() { }").contains("déjà"));
        assert!(message("fn f(int $a, int $a) { }").contains("double"));
        assert!(message("fn f(int $a = 1, int $b) { }").contains("défaut"));
        assert!(message("fn f() { return 1 }").contains("type de retour"));
        assert!(message("fn f(): int { return }").contains("renvoyer"));
        assert!(message("fn f(truc $a) { }").contains("type inconnu"));
        assert!(message("if true { fn f() { } }").contains("premier niveau"));
    }

    #[test]
    fn use_chemin_fixe() {
        let program = parse("use '_a'\necho 1").unwrap();
        assert_eq!(program.uses[0].0, "_a");
        assert!(message("use \"_$a\"").contains("texte fixe"));
        assert!(message("use '_a' . 'b'").contains("retour à la ligne"));
        assert!(message("if true { use '_a' }").contains("premier niveau"));
    }

    #[test]
    fn superglobales_reservees() {
        assert!(message("fn f(array $session) { }").contains("réservé"));
        assert!(message("foreach [1] as $get { }").contains("réservé"));
        assert!(parse("$session['a'] = 1").is_ok());
    }

    #[test]
    fn blocs() {
        let program =
            parse("if $a { echo 1 }\nelseif $b { echo 2 } else if $c { } else { echo 3 }").unwrap();
        let StmtKind::If {
            branches,
            otherwise,
        } = &program.body[0].kind
        else {
            panic!("un `if` était attendu");
        };
        assert_eq!(branches.len(), 3);
        assert!(otherwise.is_some());
        for source in [
            "foreach $a as $v { }",
            "foreach ($a as $k => $v) { }",
            "foreach ($a) as $v { }",
        ] {
            assert!(parse(source).is_ok(), "{source}");
        }
    }

    #[test]
    fn blocs_erreurs() {
        assert!(message("break").contains("boucle"));
        assert!(message("if true { echo 1").contains("jamais fermé"));
        assert!(message("echo 1 echo 2").contains("retour à la ligne"));
        assert!(parse("}").is_err());
    }

    #[test]
    fn imbrication_excessive() {
        let source = format!("echo {}1{}", "(".repeat(5000), ")".repeat(5000));
        assert!(message(&source).contains("imbriqué"));
        assert!(message(&format!("echo {}1", "-".repeat(5000))).contains("imbriqué"));
        assert!(message(&"if true { ".repeat(5000)).contains("imbriqué"));
    }

    #[test]
    fn interpolation() {
        assert!(parse(r#"echo "a {$b['c'] + 1} d""#).is_ok());
        assert!(message(r#"echo "{$a $b}""#).contains("`}`"));
    }
}
