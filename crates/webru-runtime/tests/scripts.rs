//! Tests de bout en bout : un script en entrée, sa sortie (ou son erreur) en résultat.

use std::time::Duration;

use webru_runtime::{Data, Key, NoDatabase, Request, RuntimeError, Text};

fn run(source: &str) -> (String, Result<(), RuntimeError>) {
    let program = webru_parser::parse(source).expect("erreur de syntaxe dans le test");
    let mut output = Vec::new();
    let result = webru_runtime::run(&program, &mut output);
    (String::from_utf8(output).unwrap(), result)
}

#[track_caller] // en cas d'échec, montre la ligne du test et pas celle-ci
fn check(source: &str, expected: &str) {
    let (output, result) = run(source);
    assert_eq!(result, Ok(()));
    assert_eq!(output, expected);
}

#[track_caller]
fn check_error(source: &str, expected: &str) -> RuntimeError {
    let err = run(source).1.expect_err("une erreur était attendue");
    assert!(
        err.message.contains(expected),
        "message reçu : {}",
        err.message
    );
    err
}

#[test]
fn calculs() {
    check("echo 1 + 2 * 3", "7");
    check(
        "echo 7 / 2, ' ', 6 / 2, ' ', intdiv(7, 2), ' ', 7 % 3",
        "3.5 3 3 1",
    );
    check("echo 1 + 0.5", "1.5");
    check("echo 'a' . 1 + 2 . true", "a3true");
    check("echo -2 - -3", "1");
}

#[test]
fn calculs_erreurs() {
    check_error("echo 1 / 0", "division par zéro");
    check_error("echo 1 % 0", "division par zéro");
    check_error("echo 9223372036854775807 + 1", "trop grand");
    check_error("echo '1' + 1", "`.`");
}

#[test]
fn comparaisons() {
    check(
        "echo 1 == 1.0, 'a' < 'b', 2 >= 3, [1, 'a'] == [1, 'a']",
        "truetruefalsetrue",
    );
    check(
        "echo Some(1) == Some(1), None == Some(1), None == None",
        "truefalsetrue",
    );
    check_error("echo 1 == '1'", "comparer int et string");
}

#[test]
fn conditions_strictes() {
    check(
        "if 1 < 2 && !false { echo 'oui' } else { echo 'non' }",
        "oui",
    );
    check("$ok = false && 1 / 0 == 1\necho $ok", "false");
    check_error("if 1 { }", "bool");
}

#[test]
fn boucles() {
    check(
        "$i = 0\nwhile true {\n $i += 1\n if $i == 2 { continue }\n if $i > 4 { break }\n echo $i\n}",
        "134",
    );
    check(
        "foreach ['a' => 1, 'b' => 'x'] as $k => $v { echo \"$k=$v \" }",
        "a=1 b=x ",
    );
}

#[test]
fn boucles_tableau_modifie_pendant_le_parcours() {
    check(
        "$a = [1, 2]\nforeach $a as $v { $a[] = $v * 10 }\necho implode(',', $a)",
        "1,2,10,20",
    );
}

#[test]
fn variables_type_fixe() {
    check("$a = 1.5\n$a = 2\necho type_of($a)", "float");
    check_error("$a = 1\n$a = 'x'", "`$a` contient un int");
    check_error("echo $absent", "`$absent` n'existe pas");
}

#[test]
fn tableaux() {
    check(
        "$a = ['x' => ['y' => 1]]\n$a['x']['y'] += 4\n$a['x'][] = 'z'\necho $a['x']['y'], $a['x'][0]",
        "5z",
    );
    check(
        "$a = [5 => 'a', 'b']\necho implode(',', array_keys($a))",
        "5,6",
    );
    // Copie indépendante, comme en PHP.
    check(
        "$a = [1]\n$b = $a\n$b[] = 2\necho count($a), count($b)",
        "12",
    );
}

#[test]
fn tableaux_erreurs() {
    check_error("$a = []\necho $a['x']", "'x'");
    check_error("$a = []\n$a['x']['y'] = 1", "'x'");
    check_error("$a = 1\n$a[] = 2", "pas à int");
    check_error("$a = [9223372036854775807 => 1]\n$a[] = 2", "clé");
}

#[test]
fn options() {
    check(
        "$a = ['x' => 1]\necho $a['x'] ?? 0, $a['z'] ?? 0, $a['z']['t'] ?? 9",
        "109",
    );
    check("echo None ?? 'défaut', Some(3) ?? 4", "défaut3");
    check("echo strpos('été', 't') ?? 99", "1");
    check_error("echo Some(1)", "??");
    check_error("$a = 1\necho $a ?? 2", "inutile");
}

#[test]
fn fonctions() {
    check(
        "echo fact(5)\nfn fact(int $n): int {\n if $n <= 1 { return 1 }\n return $n * fact($n - 1)\n}",
        "120",
    );
    check(
        "fn f(int $a, float $b = 2): float { return $a * $b }\necho f(3), f(3, 0.5)",
        "61.5",
    );
    check("$x = 1\nfn f() { $x = 'local' }\nf()\necho $x", "1");
}

#[test]
fn fonctions_erreurs() {
    check_error(
        "fn f(int $a) { }\nf('x')",
        "`$a` doit être de type int, reçu string",
    );
    check_error("fn f(int $a) { }\nf()", "attend 1");
    check_error("fn f(): int { }\nf()", "sans `return`");
    check_error("fn f(): Option<int> { return 1 }\nf()", "Some(...)");
    check_error("fn f() { }\necho f()", "ne renvoie pas");
    check_error("$x = 1\nfn f() { echo $x }\nf()", "`$x`");
    check_error("absente()", "`absente` n'existe pas");
    check_error("fn count() { }", "native");
}

#[test]
fn fonctions_comme_valeurs() {
    let source = "fn double(int $n): int { return $n * 2 }
        fn applique(fn(int): int $f, int $n): int { return $f($n) }\n";
    check(&format!("{source}echo applique(double(...), 4)"), "8");
    check("$f = strtoupper(...)\necho $f('a')", "A");
    check(
        "fn page404(): string { return '404' }\n$pages = []\n$p = $pages['x'] ?? page404(...)\necho $p()",
        "404",
    );
    check_error(
        "fn g(string $s): int { return 1 }\nfn h(fn(int): int $f) { }\nh(g(...))",
        "reçu fn(string): int",
    );
}

#[test]
fn recursion_infinie() {
    check_error("fn f() { f() }\nf()", "récursion");
    check_error(
        "fn f(int $n): int { return 1 + (2 * f($n + 1)) }\necho f(0)",
        "récursion",
    );
}

#[test]
fn erreurs_catch() {
    check(
        "fn f(int $n): string {\n $r = 10 / $n\n return \"$r\"\n} catch $e {\n return $e['message'] . ' l.' . $e['line']\n}\necho f(2), ' ', f(0)",
        "5 division par zéro l.2",
    );
    // L'état de l'appelant est intact après une erreur attrapée.
    check(
        "fn g() { $z = 1 / 0 }\nfn f() { $y = 1\n g() } catch $e { echo $y }\n$x = 7\nf()\necho $x",
        "17",
    );
}

#[test]
fn erreurs_or_fail() {
    let err = check_error(
        "$a = 1 / 0 or fail 'Calcul impossible'",
        "Calcul impossible",
    );
    assert_eq!(err.cause.unwrap().message, "division par zéro");
    let err = check_error("$a = None or fail \"Rien\"", "Rien");
    assert_eq!(err.cause, None);
    check("$a = Some(3) or fail 'x'\necho $a + 1", "4");
    check(
        "fn f() { $a = 1 / 0 or fail 'Oups' } catch $e { echo $e['message'], ' ', $e['cause'] ?? '' }\nf()",
        "Oups division par zéro",
    );
}

#[test]
fn sortie_conservee_avant_erreur() {
    let (output, result) = run("echo 'avant'\necho 1 / 0");
    assert_eq!(output, "avant");
    assert!(result.is_err());
}

#[test]
fn fonctions_natives() {
    check("echo strlen('été'), strtoupper('é'), trim(' a ')", "3Éa");
    check("echo implode('-', explode(',', 'a,b,c'))", "a-b-c");
    check(
        "echo htmlspecialchars('<a href=\"x\">&')",
        "&lt;a href=&quot;x&quot;&gt;&amp;",
    );
    check(
        "echo to_int('42') ?? 0, to_int('4x') ?? 0, to_int(3.9) ?? 0",
        "4203",
    );
    check(
        "echo in_array(2, ['a', 2]), array_key_exists('a', ['a' => None])",
        "truetrue",
    );
    check_error("strlen(1)", "(int)");
    check_error("strlen()", "attend 1");
}

#[test]
fn textes_unicode() {
    // Un drapeau et une famille : plusieurs codes Unicode, un seul caractère visible.
    check("echo strlen('🇫🇷👨‍👩‍👧é')", "3");
    check("echo strpos('🇫🇷x', 'x') ?? 9", "1");
    check(
        "echo strlen('你好世界'), substr('你好世界', 1, 2), strpos('你好', '好') ?? 9",
        "4好世1",
    );
    check("echo substr('नमस्ते', 0, 2), substr('👨‍👩‍👧x', 0, 1)", "नम👨‍👩‍👧");
    check(
        "$名字 = '小明'\nfn 问候(string $谁): string { return \"你好，{$谁}！\" }\necho 问候($名字)",
        "你好，小明！",
    );
    check("echo ['ключ' => 'مرحبا']['ключ']", "مرحبا");
    check_error("substr('a', -1, 1)", "positifs");
    check("echo urlencode('été & co')", "%C3%A9t%C3%A9%20%26%20co");
}

#[test]
fn imbrication_de_valeurs() {
    check_error("$a = []\nwhile true { $a = [$a] }", "imbriqués");
    check_error("$a = None\nwhile true { $a = Some($a) }", "imbriqués");
    check_error("$a = []\nwhile true { $a['x'] = $a }", "imbriqués");
    check_error("$a = [[]]\nwhile true { $a[0]['x'] = $a }", "imbriqués");
}

fn handle(source: &str, request: &Request) -> Result<webru_runtime::Response, RuntimeError> {
    let program = webru_parser::parse(source).unwrap();
    webru_runtime::handle(&program, request, &mut NoDatabase, &mut Vec::new())
}

#[test]
fn requete_session() {
    let mut request = Request::default();
    let source = "fn visite() { $session['n'] = ($session['n'] ?? 0) + 1 }\nvisite()";
    for expected in 1..=2 {
        request.session = handle(source, &request).unwrap().session;
        let n = (Key::Str(Text::trusted("n")), Data::Int(expected));
        assert_eq!(request.session, vec![n]);
    }
    let err = handle("$session['f'] = count(...)", &request).unwrap_err();
    assert!(err.message.contains("fonction"));
}

#[test]
fn requete_reponse() {
    let request = Request::default();
    let response = handle("redirect('/merci')", &request).unwrap();
    assert_eq!(response.status, 303);
    assert_eq!(response.location.as_deref(), Some("/merci"));
    assert_eq!(handle("http_status(404)", &request).unwrap().status, 404);
    assert!(handle("http_status(99)", &request).is_err());
    assert!(handle("redirect(\"/a\\r\\nSet-Cookie: x\")", &request).is_err());
}

#[test]
fn requete_duree_limitee() {
    let request = Request {
        time_limit: Some(Duration::from_millis(50)),
        ..Request::default()
    };
    for source in [
        "while true { }",
        "fn f() { while true { } } catch $e { }\nwhile true { f() }",
    ] {
        let err = handle(source, &request).unwrap_err();
        assert!(err.message.contains("trop long"), "{}", err.message);
    }
}

#[test]
fn donnees_du_visiteur_echappees() {
    let request = Request {
        get: vec![("nom".to_string(), "<script>".to_string())],
        html: true,
        ..Request::default()
    };
    for refused in [
        "echo $get['nom']",
        "echo \"Bonjour {$get['nom']}\"",
        "echo 'a' . $get['nom']",
        "$t = 'a'\n$t .= $get['nom']\necho $t",
        "echo strtoupper(trim($get['nom']))",
        "echo implode(',', array_values($get))",
        "echo implode(',', explode('i', $get['nom']))",
        "echo str_replace('a', $get['nom'], 'a')",
        "foreach $get as $cle => $v { echo $cle }",
        "$t = [$get['nom'] => 1]\necho implode('', array_keys($t))",
        "echo $request['path']",
        "fn f() { $x = $get[$get['nom']] } catch $e { echo $e['message'] }\nf()",
        "redirect($get['nom'])",
    ] {
        let err = handle(refused, &request).expect_err(refused);
        assert!(err.message.contains("visiteur"), "{refused} : {err}");
    }
    for accepted in [
        "echo '<p>' . htmlspecialchars($get['nom']) . '</p>'",
        "echo to_int($get['nom']) ?? 0, strlen($get['nom'])",
        "redirect('/recherche?q=' . urlencode($get['nom']))",
    ] {
        assert!(handle(accepted, &request).is_ok(), "{accepted}");
    }
    // La marque survit au passage par la session.
    let session = handle("$session['nom'] = $get['nom']", &request)
        .unwrap()
        .session;
    let next = Request {
        session,
        html: true,
        ..Request::default()
    };
    assert!(handle("echo $session['nom']", &next).is_err());
}

#[test]
fn mots_de_passe() {
    check(
        "$h = password_hash('secret é')
        echo strpos($h, '$argon2id$') ?? 9, password_verify('secret é', $h), password_verify('autre', $h)
        echo password_verify('x', None), password_verify('secret é', Some($h))",
        "0truefalsefalsetrue",
    );
    check_error("password_verify('a', 'pas un hash')", "password_hash");
    check(
        "echo strlen(random_token()), random_token() == random_token()",
        "64false",
    );
}

#[test]
fn limite_de_tentatives() {
    check(
        "$i = 0\nwhile $i < 4 { echo rate_limit('test:limite', 2, 60)\n $i += 1 }",
        "truetruefalsefalse",
    );
    check_error("rate_limit('x', 5, 0)", "durée");
    check_error("rate_limit('x', -1, 60)", "positif");
}
