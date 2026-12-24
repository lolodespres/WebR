use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use webru_runtime::{Request, handle};
use webru_sqlite::SqliteDatabase;

const TABLES: &str = "db_migrate([
    'CREATE TABLE membres (id INTEGER PRIMARY KEY, nom TEXT NOT NULL, bio TEXT, age INTEGER) STRICT'
])\n";

fn path(name: &str) -> PathBuf {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&folder);
    SqliteDatabase::default_path(&folder)
}

fn run(path: &PathBuf, source: &str, limit: Option<Duration>) -> Result<String, String> {
    let program = webru_parser::parse(source).unwrap();
    let mut output = Vec::new();
    let mut database = SqliteDatabase::new(path, limit);
    handle(&program, &Request::default(), &mut database, &mut output)
        .map(|_| String::from_utf8(output).unwrap())
        .map_err(|err| err.message)
}

#[track_caller]
fn check(name: &str, source: &str, expected: &str) {
    assert_eq!(
        run(&path(name), &format!("{TABLES}{source}"), None).as_deref(),
        Ok(expected)
    );
}

#[track_caller]
fn check_error(name: &str, source: &str, expected: &str) {
    let err = run(&path(name), &format!("{TABLES}{source}"), None).unwrap_err();
    assert!(err.contains(expected), "message reçu : {err}");
}

#[test]
fn requetes() {
    check(
        "requetes",
        "echo db_insert('INSERT INTO membres (nom) VALUES (?)', ['Léa'])
        echo db_insert('INSERT INTO membres (nom) VALUES (:nom)', ['nom' => \"L'été 你好\"])
        echo db_execute('UPDATE membres SET age = ?', [Some(30)])
        foreach db_query('SELECT id, nom FROM membres ORDER BY id') as $m { echo $m['id'], $m['nom'] }
        echo type_of(db_first('SELECT * FROM membres WHERE id = ?', [9])), db_query('SELECT COUNT(*) AS n FROM membres')[0]['n']",
        "1221Léa2L'été 你好Option2",
    );
}

#[test]
fn valeurs_absentes() {
    // Une colonne qui peut être vide donne toujours une Option, même remplie.
    check(
        "absentes",
        "db_insert('INSERT INTO membres (nom, bio, age) VALUES (?, ?, ?)', ['a', None, 5])
        $m = db_first('SELECT * FROM membres') or fail 'vide'
        echo type_of($m['nom']), type_of($m['bio']), type_of($m['age']), $m['bio'] ?? 'rien', $m['age'] ?? 0",
        "stringOptionOptionrien5",
    );
}

#[test]
fn erreurs() {
    check_error("e1", "db_query('SELECT * FROM absente')", "absente");
    check_error(
        "e2",
        "db_query('SELECT nom FROM membres WHERE id = ?')",
        "attend 1",
    );
    check_error(
        "e3",
        "db_query('SELECT nom FROM membres WHERE id = :id', ['x' => 1])",
        ":x",
    );
    check_error(
        "e4",
        "db_execute('DELETE FROM membres; DELETE FROM membres')",
        "une seule",
    );
    check_error("e5", "db_execute('COMMIT')", "interdit");
    check_error("e6", "db_execute(' attach ? AS x', ['/tmp/x'])", "interdit");
    check_error(
        "e7",
        "db_insert('INSERT INTO membres (nom) VALUES (?)', [None])",
        "NOT NULL",
    );
    check_error(
        "e8",
        "db_insert('INSERT INTO membres (nom, age) VALUES (?, ?)', ['a', 'x'])",
        "TEXT",
    );
    check_error("e9", "db_query('SELECT \"nmo\" FROM membres')", "nmo");
    check_error("e10", "db_execute('SELECT 1')", "db_query");
}

#[test]
fn transaction_annulee_si_le_script_echoue() {
    let path = path("annulation");
    let insert = "db_insert('INSERT INTO membres (nom) VALUES (?)', ['a'])\n";
    assert!(run(&path, &format!("{TABLES}{insert}echo 1 / 0"), None).is_err());
    let count = "echo db_query('SELECT COUNT(*) AS n FROM membres')[0]['n']";
    assert_eq!(run(&path, &format!("{TABLES}{count}"), None).unwrap(), "0");
    assert_eq!(
        run(&path, &format!("{TABLES}{insert}{count}"), None).unwrap(),
        "1"
    );
}

#[test]
fn migrations() {
    let path = path("migrations");
    let first = "'CREATE TABLE a (x INTEGER); INSERT INTO a VALUES (1)'";
    let second = "'ALTER TABLE a ADD COLUMN y TEXT'";
    let count = "echo count(db_query('SELECT * FROM a')[0])";
    for _ in 0..2 {
        assert_eq!(
            run(&path, &format!("db_migrate([{first}])\n{count}"), None).unwrap(),
            "1"
        );
    }
    let both = format!("db_migrate([{first}, {second}])\n{count}");
    assert_eq!(run(&path, &both, None).unwrap(), "2");
    let err = run(&path, &format!("db_migrate([{first}])"), None).unwrap_err();
    assert!(err.contains("2 étapes"), "{err}");
}

#[test]
fn requete_trop_longue() {
    let sql =
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n) SELECT COUNT(*) FROM n";
    let limit = Some(Duration::from_millis(100));
    let err = run(&path("longue"), &format!("db_query('{sql}')"), limit).unwrap_err();
    assert!(err.contains("trop longue"), "{err}");
}

#[cfg(unix)]
#[test]
fn dossier_prive() {
    use std::os::unix::fs::PermissionsExt;
    let path = path("prive");
    run(&path, TABLES, None).unwrap();
    let mode = fs::metadata(path.parent().unwrap())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}
