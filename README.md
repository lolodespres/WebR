# webRu

Un langage web inspiré de PHP (le `$`, les tableaux associatifs, un cycle de vie par requête),
sans point-virgule et sans `null` (`Option<T>` à la place). Le moteur est écrit en Rust.

Projet personnel et fil rouge pour apprendre Rust. Vision complète :
[docs/cahier-des-charges.md](docs/cahier-des-charges.md).

**Règles d'or** : mondial, solide, web d'abord, sécurisé.

## État

| Étape | État |
|---|---|
| Initialisation (dépôt, workspace Cargo) | fait |
| Lexer | fait |
| Parser (AST) | fait |
| Interpréteur v0.1 | fait |
| Intégration web (`axum`, `$session`, HTTPS post-quantique) | fait |
| Base de données SQLite, mots de passe, limite de tentatives | fait |
| Partage de code entre pages (`use`) | fait |
| Classes, vérification des types avant exécution | à faire |
| Bibliothèque standard, éditions | à faire |

## Organisation

```text
crates/
  webru-lexer/     texte source -> jetons
  webru-parser/    jetons -> AST
  webru-runtime/   exécution de l'AST, arène mémoire, sessions
  webru-server/    serveur HTTP(S), sessions, protections
  webru-sqlite/    base de données SQLite
  webru-cli/       la commande `webru`
docs/              cahier des charges, décisions de conception
examples/          scripts webRu (.wru)
```

## Commandes

```sh
cargo webru run examples/bases.wru           # exécute un script
cargo webru serve examples/site              # sert un site sur http://127.0.0.1:8000
cargo webru serve examples/site --prod       # erreurs cachées aux visiteurs
cargo webru check examples/bases.wru         # vérifie seulement la syntaxe
cargo test                                   # tous les tests
cargo test -p webru-lexer nombres            # les tests dont le nom contient « nombres »
cargo webru tokens examples/bienvenue.wru    # affiche les jetons d'un script
cargo clippy --all-targets                   # linter
cargo fmt                                    # formatage standard
```

## Licence

GPL v3 : voir [LICENSE](LICENSE).
