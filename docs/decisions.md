# Décisions de conception de webRu

Les choix de langage déjà tranchés, avec leur raison, pour ne pas les rediscuter sans le savoir.

## D1 — Pas de variables dynamiques (2026-11-20)

`$$nom` et `${$expr}` n'existent pas. À la place : un tableau associatif.

```php
$valeurs[$nom] = "x"
echo $valeurs[$nom] ?? "absent"
```

Raisons :
- le parser doit pouvoir vérifier les types et les `Option` de chaque variable ;
- sécurité : un visiteur ne doit jamais pouvoir choisir quelle variable est lue ou écrasée ;
- PHP a dû changer le sens de `$$a['x']` entre PHP 5 et PHP 7, une rupture contraire à
  « Don't break the web » ;
- chaque variable peut être associée à une case de l'arène avant l'exécution.

## D2 — Pas d'appel de fonction par son nom (2026-11-20)

`$nom()` avec une chaîne de caractères, ou `$$nom()`, n'existent pas. Les fonctions sont des
**valeurs** (syntaxe de PHP 8.1) :

```php
$salut = bonjour(...)         // la fonction elle-même, de type fn(string): string
echo $salut("Léa")
```

Raisons : signatures vérifiables ; un visiteur ne peut pas faire appeler une fonction
arbitraire. Le routage dynamique passe par un tableau de fonctions avec repli :
`$pages[$page] ?? page404(...)`.

## D3 — Variantes de comportement : interfaces avec méthodes par défaut (2026-11-20)

Pas de mécanisme qui chercherait `faitUnTrucAlaManiereDe{$spec}` et se replierait sur
`faitUnTrucBase`. Quand les classes arriveront :
- une interface fournit les implémentations par défaut ;
- une classe par variante redéfinit seulement ce qui change ;
- la variante est choisie **une seule fois**, à un seul endroit.

Raisons : une faute de frappe ou une signature différente devient une erreur détectée au lieu
d'un repli silencieux sur la version de base ; le code reste trouvable par une recherche. C'est le
même motif que le trait `SessionStore` du moteur.

## D4 — Gestion native des erreurs (2026-11-20)

Trois niveaux, du plus général au plus précis.

**1. Par défaut : message global en fin de requête.** Une erreur non traitée remonte jusqu'à la
requête, qui s'arrête proprement et affiche le message global (configurable une fois). Les autres
requêtes ne sont pas touchées.
- En développement : tous les détails (fichier, ligne, cause).
- En production : un message neutre pour le visiteur, les détails dans les logs.

**2. Par fonction : un `catch` attaché au corps, à la manière de Ruby.** Il remplace le
comportement par défaut pour cette fonction. Il doit renvoyer une valeur du type de la fonction,
ou laisser remonter l'erreur (vérifié par le parser).

```php
fn afficherProfil(int $id): string {
    $user = chargerUtilisateur($id)
    return "Bonjour {$user->nom}"
} catch $e {
    return "Profil indisponible pour le moment"
}
```

**3. Par ligne : `or fail "message"`.** Le message est écrit sur l'étape qui peut échouer (comme
le `.context(...)` de la crate Rust `anyhow`).

```php
fn afficherCommande(int $id): string {
    $user = chargerUtilisateur($id) or fail "Utilisateur introuvable"
    $commande = chargerCommande($user) or fail "Commande indisponible"
    return "Commande n° {$commande->numero}"
}
```

Raison commune : une erreur ne doit jamais être transformée en valeur inventée (`0.0`, chaîne
vide…). Ce serait le problème du `null` silencieux sous une autre forme.

Validé : `or fail` fonctionne aussi sur une `Option` (`None` devient une erreur). On a ainsi `??` pour
donner une valeur par défaut et `or fail` pour signaler une absence anormale :
`$user = Database::find($id) or fail "Utilisateur introuvable"`.

Un seul réglage change ce que voit le visiteur, message de `fail` compris :

| Mode | Page affichée | Activation |
|---|---|---|
| debug | message de `fail`, cause, fichier et ligne | par défaut, ou `--debug` |
| prod | « Une erreur est survenue. » | `--prod`, ou `WEBRU_MODE=prod` |

Les détails vont toujours dans les logs. Le mode debug est refusé si le site est accessible depuis
une autre machine.

Encore ouvert : comment une fonction annonce qu'elle peut échouer (exceptions implicites comme en
PHP, ou type visible `Result<T, Erreur>` dans la signature). La v0.1 utilise des exceptions implicites.

En v0.1, `$e` est un tableau : `$e['message']`, `$e['file']`, `$e['line']` et `$e['cause']` (une `Option`).

## D5 — Règles d'exécution de la v0.1 (2026-12-24)

Choix faits en écrivant l'interpréteur. En cas de doute, la règle la plus stricte : l'assouplir plus
tard ne casse aucun script, la durcir si.

- **Une variable garde le type de sa première valeur.** `$a = 1` puis `$a = "x"` est une erreur.
  Seule conversion automatique : `int` vers `float`.
- **Conditions : `bool` uniquement.** Pas de `if $nombre`, il faut `if $nombre != 0`.
- **`==` est strict** : comparer un `int` et une `string` est une erreur. Il n'y a pas de `===`.
- **`/` donne toujours un `float`** ; `intdiv` pour la division entière. Division par zéro et
  dépassement d'un `int` : erreurs.
- **Clé absente** : `$a['x']` est une erreur, `$a['x'] ?? 0` donne la valeur par défaut.
- **`??` seulement là où une absence est possible** : un élément de tableau ou une `Option`.
- **Clés de tableau** : `1` et `'1'` sont deux clés différentes.
- **Tableaux copiés à l'affectation**, comme en PHP.
- **`echo`** refuse les tableaux et les `Option`, et affiche les booléens `true` / `false`.
- **Portée** : une fonction ne voit pas les variables du script. Les fonctions se déclarent au
  premier niveau et sont utilisables avant leur déclaration.
- **Affectation = instruction**, pas expression : `if $a = 1` est une erreur de syntaxe.
- `strlen` et `strpos` comptent en caractères, pas en octets (précisé en D6).
- **Superglobales** : `$session`, `$get`, `$post` et `$request` sont visibles partout. Leur nom est réservé.

Les types sont vérifiés **à l'exécution** pour l'instant. La vérification avant exécution, prévue au
cahier des charges, reste à écrire.

## D6 — Encodage : UTF-8 partout, vérifié aux frontières (2026-12-24)

À l'intérieur du moteur, un texte est **toujours** de l'UTF-8 valide. Tout est contrôlé à l'entrée ;
ce qui n'est pas valide est refusé avec un message clair, jamais réparé en silence.

- **Fichiers source** : UTF-8 obligatoire. BOM et fins de ligne Windows acceptés et gommés.
- **Formulaires et adresses** : UTF-8 obligatoire, sinon erreur 400.
- **Accents** : `é` peut s'écrire avec un ou deux codes Unicode. Tout est ramené à la même forme (NFC)
  à l'entrée, donc un même texte saisi sur deux systèmes reste égal.
- **Réponses** : les pages annoncent toujours `charset=utf-8`.
- **Toutes les langues** : noms de variables, de fonctions et de fichiers compris (`$名字`, `$имя`).
- **`strlen`, `strpos`, `substr`** comptent en caractères visibles : `你好` vaut 2, un drapeau vaut 1.
- **`"\u{4F60}"`** écrit un caractère par son code.
- Une langue sans espaces demande des accolades dans une chaîne : `"{$名字}你好"`, car `"$名字你好"`
  chercherait la variable `$名字你好`.

À prévoir : un type `bytes` et `decode($octets, 'gbk'): Option<string>` pour les fichiers (Windows-1252,
GBK, Big5, Shift_JIS…) ; le tri, les dates et les nombres selon la langue ; les messages d'erreur du
moteur dans d'autres langues que le français.

## D7 — Sécurité par défaut (2026-12-24)

- **XSS** : tout texte venu du visiteur (`$get`, `$post`, `$request`) est marqué, et la marque suit les
  copies, les assemblages et la session. L'afficher sans `htmlspecialchars` (ou `urlencode`) est une
  **erreur**. Même principe pour le SQL (D9).
  Limite : `htmlspecialchars` protège le texte et les attributs entre guillemets, pas l'intérieur
  d'un `<script>` ni un lien `javascript:` ; la politique CSP ci-dessous sert alors de second rempart.
- **CSRF** : un formulaire envoyé depuis un autre site est refusé ; cookies `SameSite=Lax`.
- **Sessions** (D13) : identifiant de 256 bits, cookie `HttpOnly` (et `Secure` en production), identifiant
  inconnu jamais adopté, `session_regenerate()` à appeler lors d'une connexion.
- **En-têtes** : `Content-Security-Policy` stricte (pas de JavaScript ni de style écrits dans la page).
- **Fichiers** : seules quelques extensions sont servies ; jamais le code source, un fichier caché
  ou un fichier hors du dossier.
- **Limites** : 30 s par script, 1 Mo par envoi, 128 scripts à la fois. Pas encore de limite de
  mémoire par script.
- **Erreurs** : une page en erreur n'affiche rien à moitié et ne modifie pas la session. En production,
  message neutre, détails dans les logs.
- **Code source** : les caractères invisibles qui inversent l'affichage sont refusés (« Trojan Source »).
- **Moteur** : `unsafe` interdit dans le code du projet.

## D8 — Cryptographie et post-quantique (2026-12-24)

Règle : ne jamais écrire notre propre cryptographie, utiliser des bibliothèques reconnues.

- **HTTPS** : TLS 1.3 seulement, échange de clés hybride `X25519MLKEM768` en premier choix, contre
  l'enregistrement du trafic aujourd'hui pour le déchiffrer plus tard avec un ordinateur quantique.
  Un navigateur trop ancien retombe sur l'échange classique.
- **Derrière un proxy** (nginx, Caddy…), c'est le proxy qui fait le HTTPS : la protection dépend de lui.
- **Certificats** : leur signature reste classique, faute d'autorités publiques en délivrant de
  post-quantiques. À suivre (ML-DSA, FIPS 204).
- **Identifiants de session** : 256 bits de hasard, hors de portée d'un ordinateur quantique.
- **À venir** : chiffrement avec des clés de 256 bits ; le nom de
  l'algorithme conservé avec chaque donnée, pour pouvoir en changer sans rien casser.

## D9 — Base de données (2026-12-24)

SQLite, sans installation ni configuration : un fichier `.webru/data.sqlite` dans le dossier du site,
créé à la première requête et jamais servi (`--db` pour le placer ailleurs).

```php
$id = db_insert('INSERT INTO messages (texte) VALUES (?)', [$post['texte']])
foreach db_query('SELECT * FROM messages WHERE auteur = :nom', ['nom' => $nom]) as $m { ... }
$membre = db_first('SELECT * FROM membres WHERE id = ?', [$id]) or fail "Membre introuvable"
$nombre = db_execute('DELETE FROM messages WHERE auteur = ?', [$nom])
```

- **Injection SQL impossible par oubli** : un texte SQL contenant une donnée du visiteur, ou un texte lu
  dans la base, est une **erreur**. Ces données passent par `?` ou `:nom`.
- **Les textes lus dans la base sont à échapper** comme ceux du visiteur : ils viennent souvent de lui.
- **Un script = une transaction.** Si le script échoue, aucune de ses écritures n'est gardée. Pas de
  `BEGIN` ni de `COMMIT` à écrire. Une écriture bloque celles des autres visiteurs jusqu'à la fin du
  script : écrire le plus tard possible.
- **Pas de `null`** : une colonne qui peut être vide donne toujours une `Option`, même remplie ; une
  colonne `NOT NULL` donne directement la valeur.
- **`db_migrate([...])`** construit et fait évoluer la base : chaque étape n'est exécutée qu'une fois. On
  ajoute des étapes à la fin, on ne modifie ni n'enlève les anciennes.
- Le moteur ne connaît que le trait `Database` : MySQL ou PostgreSQL pourront s'y ajouter. `rusqlite`
  plutôt que `sqlx`, prévu au départ : l'interpréteur n'est pas asynchrone.

## D10 — Mots de passe (2026-12-24)

- `password_hash($mdp)` et `password_verify($mdp, $empreinte)`, comme en PHP, avec Argon2id.
- `password_verify` accepte une `Option` : avec `None` (compte inconnu), il répond `false` dans le même
  temps, pour ne pas révéler quels comptes existent.
- Au plus 4 calculs à la fois, pour qu'une rafale de connexions ne sature pas la mémoire. Contre les
  essais répétés : `rate_limit` (D12).
- `random_token()` : 256 bits de hasard, pour un lien de réinitialisation par exemple.

## D11 — Partager du code entre fichiers (2026-12-24)

```php
use '_commun'          // charge _commun.wru, dans le même dossier
use 'outils/_dates'
```

- **Un fichier partagé ne contient que des fonctions.** L'utiliser n'exécute rien et ne crée aucune
  variable : l'ordre des `use` ne compte pas, et un même fichier n'est chargé qu'une fois.
- **Chemin fixe**, jamais une variable : un visiteur ne peut pas choisir le fichier chargé (la faille
  classique du `include $page` de PHP). Rien n'est lu hors du dossier du site.
- **Un nom qui commence par `_`** (fichier ou dossier) n'est jamais servi aux visiteurs.
- **Deux fonctions du même nom** dans deux fichiers : erreur, avec le nom des deux fichiers. Des espaces
  de noms viendront avec les classes.
- Les erreurs indiquent le fichier et la ligne où elles se produisent ; `$e['file']` dans un `catch`.

## D12 — Limiter les tentatives (2026-12-24)

```php
if !rate_limit("connexion:{$request['ip']}:$nom", 10, 900) {
    return 'Trop de tentatives : réessaie dans 15 minutes.'
}
```

- `rate_limit($cle, $max, $secondes)` compte un essai et renvoie `false` au-delà de `$max` pendant la
  durée. La clé est libre : connexion, formulaire de contact, envoi de courriel…
- Mettre l'adresse du visiteur (`$request['ip']`) dans la clé. Avec le nom seul, n'importe qui pourrait
  bloquer le compte de quelqu'un d'autre.
- Compteurs en mémoire, de taille bornée : ils repartent à zéro au redémarrage du serveur.
- Derrière un proxy, lancer avec `--proxy` : sinon tous les visiteurs ont l'adresse du proxy. Sans
  proxy, ne pas mettre cette option : un visiteur pourrait s'inventer une adresse.

## D13 — Sessions conservées (2026-12-24)

- Les sessions sont dans `sessions.sqlite`, à côté de la base du site mais séparées d'elle : elles
  survivent à un redémarrage, et les scripts n'y ont pas accès.
- Le fichier ne contient que l'empreinte des identifiants : le voler ne permet pas de se connecter à la
  place d'un visiteur. Le contenu des sessions, lui, n'est pas chiffré.
- Une session inutilisée pendant 2 heures est oubliée.
