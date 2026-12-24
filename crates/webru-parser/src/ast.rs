//! L'arbre syntaxique : la structure d'un script, sans les détails d'écriture.

use std::fmt;

use webru_lexer::Span;

/// Variables fournies par le moteur et visibles partout, y compris dans les fonctions.
pub const SUPERGLOBALS: [&str; 4] = ["session", "get", "post", "request"];

/// Un script complet.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Program {
    /// Les fichiers lus, celui du script en premier. Vide si le programme vient d'un simple texte.
    pub files: Vec<SourceFile>,
    /// Les `use '...'` du fichier. [`crate::load`] les remplace par les fonctions trouvées.
    pub uses: Vec<(String, Span)>,
    /// Les fonctions, utilisables partout, même avant leur déclaration.
    pub functions: Vec<Function>,
    /// Les instructions hors de toute fonction.
    pub body: Block,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SourceFile {
    pub name: String,
    pub source: String,
}

pub type Block = Vec<Stmt>;

#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    /// Numéro du fichier qui la déclare, dans [`Program::files`].
    pub file: usize,
    pub name: String,
    pub params: Vec<Param>,
    /// `None` : la fonction ne renvoie rien.
    pub return_type: Option<Type>,
    pub body: Block,
    /// `} catch $e { ... }` attaché au corps.
    pub catch: Option<Catch>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub ty: Type,
    pub default: Option<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Catch {
    pub variable: String,
    pub body: Block,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Type {
    Int,
    Float,
    String,
    Bool,
    Array,
    /// `Box` : un type récursif a besoin d'une indirection pour avoir une taille connue.
    Option(Box<Type>),
    /// `fn(int, string): bool`
    Fn(Vec<Type>, Option<Box<Type>>),
}

/// Écrit le type comme dans un script webRu.
impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Int => write!(f, "int"),
            Type::Float => write!(f, "float"),
            Type::String => write!(f, "string"),
            Type::Bool => write!(f, "bool"),
            Type::Array => write!(f, "array"),
            Type::Option(inner) => write!(f, "Option<{inner}>"),
            Type::Fn(params, result) => {
                let params: Vec<String> = params.iter().map(Type::to_string).collect();
                write!(f, "fn({})", params.join(", "))?;
                match result {
                    Some(result) => write!(f, ": {result}"),
                    None => Ok(()),
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    Expr(Expr),
    Echo(Vec<Expr>),
    /// `$a = 1`, `$a['x'] += 1`, `$a[] = 2`
    Assign {
        target: Target,
        op: AssignOp,
        value: Expr,
    },
    If {
        /// Le `if` et ses `elseif` : (condition, bloc).
        branches: Vec<(Expr, Block)>,
        otherwise: Option<Block>,
    },
    While {
        condition: Expr,
        body: Block,
    },
    Foreach {
        array: Expr,
        key: Option<String>,
        value: String,
        body: Block,
    },
    Break,
    Continue,
    Return(Option<Expr>),
}

/// Ce qui peut se trouver à gauche d'un `=` : une variable, suivie ou non d'index.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub variable: String,
    pub path: Vec<Step>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// `[expr]`
    Key(Expr),
    /// `[]` : ajout en fin de tableau.
    Append,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Set,
    Add,
    Sub,
    Concat,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    /// Chaîne : une suite de morceaux à concaténer.
    Str(Vec<StrPiece>),
    /// `[1, 'cle' => 2]` : (clé éventuelle, valeur).
    Array(Vec<(Option<Expr>, Expr)>),
    None,
    Some(Box<Expr>),
    Variable(String),
    Index(Box<Expr>, Box<Expr>),
    /// `nom(args)`
    Call(String, Vec<Expr>),
    /// `$f(args)`
    CallValue(Box<Expr>, Vec<Expr>),
    /// `nom(...)` : la fonction elle-même.
    FunctionRef(String),
    Unary(UnaryOp, Box<Expr>),
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    /// `a ?? b`
    Coalesce(Box<Expr>, Box<Expr>),
    /// `expr or fail "message"`
    OrFail(Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum StrPiece {
    Lit(String),
    Expr(Expr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Concat,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    And,
    Or,
}

impl BinaryOp {
    /// L'opérateur tel qu'il s'écrit dans un script.
    pub fn symbol(self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Rem => "%",
            BinaryOp::Concat => ".",
            BinaryOp::Eq => "==",
            BinaryOp::NotEq => "!=",
            BinaryOp::Lt => "<",
            BinaryOp::LtEq => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::GtEq => ">=",
            BinaryOp::And => "&&",
            BinaryOp::Or => "||",
        }
    }
}
