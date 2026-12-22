# Contribuer à Kernos

Merci de votre intérêt pour **Kernos** !

## Règles de base

1. **Formatage** : Tout le code Rust doit être formaté avec `cargo fmt`.
2. **Linting** : Assurez-vous que `cargo clippy --workspace --all-targets` passe sans avertissement.
3. **Tests** : Exécutez `cargo test --workspace` avant de proposer vos modifications.
4. **Isolation des couches** :
   - `kernos-ui` ne doit jamais importer d'APIs spécifiques à un OS (Win32/WHP, ioctl KVM).
   - Toute logique spécifique à l'hyperviseur doit résider dans `kernos-hypervisor`.

## Workflow Git

1. Créez une branche à partir de `main` (`feat/nom-fonctionnalite` ou `fix/nom-bug`).
2. Rédigez des commits clairs et atomiques.
3. Ouvrez une Pull Request en décrivant le contexte et les tests effectués.
