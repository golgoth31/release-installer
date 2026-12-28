# Design — Réécriture de release-installer en Rust

- **Date :** 28 décembre 2026
- **Projet :** `release-installer` (`ri`)
- **Révision de référence :** `d3be0ac` — release `2.2.1`
- **Statut :** design validé en conversation, en attente de relecture écrite
- **Décision d’organisation :** remplacer l’implémentation Go par une implémentation Rust dans ce dépôt
- **Approche :** réécriture par phases avec tests de parité avant suppression du Go

## 1. Objectif et périmètre

Réécrire `ri` en Rust tout en conservant l’expérience utilisateur du CLI et la configuration YAML existante.

Le projet doit rester un outil en ligne de commande capable de :

- initialiser sa configuration ;
- installer une release ;
- lister les releases et leurs versions ;
- supprimer une release installée ;
- mettre à jour les définitions et, lorsque cela est demandé, se mettre à jour ;
- afficher sa version et ses métadonnées de build.

Les commandes, options et valeurs par défaut du CLI documentés sont conservés. Les configurations YAML existantes doivent rester lisibles.

Le format JSON/protobuf des définitions ne fait pas partie de la compatibilité permanente exigée. Les définitions seront représentées en YAML dans l’implémentation Rust, avec une migration ou un convertisseur pour les fichiers existants. Cette migration fera l’objet de tests et ne sera pas traitée comme une rupture silencieuse du CLI.

### Non-objectifs

- Ajouter de nouvelles fonctionnalités métier sans demande explicite.
- Conserver les targets Docker cassées ou le Dockerfile absent.
- Reproduire les imperfections internes de l’implémentation Go.
- Modifier le code Go avant la validation du design écrit et du plan d’implémentation.

## 2. Architecture cible

L’implémentation Rust sera organisée en modules de responsabilité limitée :

### `cli`

Définit les commandes et options avec `clap`. La couche CLI traduit les erreurs métier en messages et codes de sortie appropriés, sans exposer de panic.

### `config`

Charge et écrit la configuration YAML existante. Le dossier d’état est calculé indépendamment du fichier `--config`, afin d’éviter des chemins vides ou des écritures sous `/`.

### `definitions` et `release`

Chargent les définitions, représentent les releases et gèrent les versions, les templates et la validation des noms, versions et chemins. Les définitions Rust utilisent le format YAML.

### `install`

Exécute le téléchargement, la vérification, l’extraction, l’installation temporaire, la bascule atomique et la création des symlinks. Chaque opération possède un répertoire de staging privé et un nettoyage garanti.

### `remove`

Supprime une installation en préservant les informations nécessaires à une reprise ou à un rollback en cas d’échec.

### `update`

Met à jour les définitions sans supprimer l’ancienne version avant validation de la nouvelle. L’auto-mise à jour ne transmet pas les flags déclencheurs à un nouveau processus et ne peut pas boucler indéfiniment.

### `platform` et `build`

Regroupent les différences de chemins, de liens, d’archives et de builds entre macOS et Linux.

## 3. Flux de données

Le flux principal d’une installation est :

1. la CLI lit la configuration et la définition demandée ;
2. le module release valide la version, les chemins et les assets ;
3. le module install télécharge dans un répertoire temporaire privé ;
4. les checksums et l’archive sont validés ;
5. l’installation est préparée sans modifier l’ancienne installation active ;
6. la bascule atomique et les liens sont effectués ;
7. le manifest et les métadonnées sont écrits après réussite.

Le flux de mise à jour des définitions est analogue : téléchargement et validation dans un emplacement temporaire, échange avec l’ancienne définition seulement après réussite, avec une sauvegarde temporaire jusqu’à la confirmation.

## 4. Erreurs, fichiers et sécurité

- Les bibliothèques retournent des erreurs avec `Result` ; elles n’appellent pas `Fatal` et ne provoquent pas de panic sur une entrée utilisateur.
- Les chemins sont validés avant toute écriture ou suppression. Les chemins absolus inattendus et les traversées de répertoires sont rejetés.
- Les écritures utilisent un fichier temporaire puis un renommage atomique lorsque le système de fichiers le permet.
- Une installation échouée conserve l’ancienne installation fonctionnelle.
- Les répertoires temporaires sont supprimés sur tous les chemins de sortie.
- Les symlinks sont examinés avec `Lstat`. Seuls les liens gérés par `ri` sont remplacés.
- Les réseaux utilisent des timeouts et une annulation propagée depuis la couche appelante.
- Les parsers XAR/CPIO valident les tailles, les intervalles et l’avancement de chaque itération. Les allocations et les tailles décompressées sont bornées ou streamées vers des fichiers temporaires.
- Les tests n’écrivent jamais sous `/` ni dans le vrai `HOME`.

## 5. Dépendances Rust proposées

Les choix suivants sont des orientations à vérifier pendant l’implémentation, pas des versions figées :

- `clap` pour le CLI ;
- `serde` et `serde_yaml` pour la configuration et les définitions YAML ;
- `reqwest` pour HTTP, avec timeouts et annulation ;
- `semver` pour les versions ;
- `tempfile` pour les staging et les tests ;
- bibliothèques Rust pour ZIP/TAR et évaluation des crates XAR/CPIO ;
- portage des parseurs XAR/CPIO si aucune crate ne couvre les formats et les cas de robustesse requis.

Aucun crate ne sera retenu sans vérification de sa couverture fonctionnelle et de sa maintenance.

## 6. Builds et publication

Cargo et GitHub Actions remplaceront le build Go. La matrice des artifacts actuels sera conservée :

- Linux : `amd64`, `arm64` et `armv7` pour les artifacts Makefile existants ;
- macOS : `amd64` et `arm64` pour les artifacts GoReleaser existants.

Les métadonnées de version, date et auteur seront injectées par le build Rust. Les targets Docker non fonctionnelles ne seront pas reprises telles quelles. La migration de release-please/GoReleaser sera traitée dans une phase de build et de publication distincte.

## 7. Tests et parité

La migration utilisera les étapes suivantes :

1. figer les fixtures CLI, configuration YAML, définitions et manifests ;
2. porter les modules avec des tests unitaires Rust ;
3. comparer les comportements Go et Rust sur les fixtures locales ;
4. tester les installations, suppressions et mises à jour avec un serveur HTTP local ;
5. tester les échecs de téléchargement, d’archive, de checksum et de bascule ;
6. exécuter `cargo fmt`, `cargo clippy`, `cargo test` et les builds de la matrice ;
7. supprimer le Go seulement après validation de la parité et du plan de migration.

Les tests couvrent notamment les chemins de traversée, les entrées malformées, les symlinks cassés, les destinations inexistantes et les installations existantes.

## 8. Critères d’acceptation

- Les commandes et options documentées du CLI sont disponibles.
- Les configurations YAML existantes sont lues correctement.
- Les définitions sont migrées vers YAML sans perte de champs métier.
- Une opération échouée ne détruit pas une installation saine.
- Aucun panic n’est provoqué par une définition, une archive ou une version malformée.
- Les builds et tests de la matrice sont reproductibles.
- La parité Go/Rust est démontrée avant la suppression du code Go.

## 9. Phases d’implémentation prévues

1. **Contrat et fixtures** : inventorier le CLI, les formats et les comportements de référence.
2. **Configuration et définitions** : porter la lecture/écriture YAML et la migration des définitions.
3. **Installation et suppression** : porter les opérations fichiers avec staging et rollback.
4. **Mise à jour** : porter les définitions et l’auto-mise à jour sans boucle.
5. **Build et CI** : porter Cargo, les artifacts et la publication.
6. **Migration finale** : valider la parité, puis supprimer le Go et mettre à jour la documentation.

Chaque phase sera suivie d’un point de validation avant la phase suivante.

## 10. Écarts de l’implémentation

Le texte ci-dessus est le design d’origine. L’implémentation s’en écarte sur ces points :

- Le module `build` s’appelle `build_info` ; `platform` ne contient que la détection de l’hôte.
- Le manifest est activé avant le lien par défaut. Seul le fichier `default` est écrit après le lien.
- Une sauvegarde est conservée volontairement, et son chemin affiché, lorsqu’un rollback ou son nettoyage échoue.
- La taille décompressée est bornée pour les packages macOS. Les archives ZIP et TAR.GZ sont streamées vers le disque sans limite.
- `ri clean <release>` ignore la version par défaut et supprime les autres, comme en Go. Avec `--version`, viser la version par défaut sans `--purge` est une erreur.
- Les artifacts Linux utilisent musl, pour rester statiques comme ceux de GoReleaser.
- La migration de l’état des versions 1.x n’est pas reprise.
