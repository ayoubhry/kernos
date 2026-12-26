# Contribuer à Kernos

Merci de votre intérêt pour **Kernos** !

## Règles de base

1. **Formatage** : Tout le code Rust doit être formaté avec `cargo fmt`.
2. **Linting** : Assurez-vous que `cargo clippy --workspace --all-targets` passe sans avertissement.
3. **Tests** : Exécutez `cargo test --workspace` avant de proposer vos modifications. Les tests qui exigent un hyperviseur se lancent à part (voir [le guide](GUIDE.md#commandes)).
4. **Isolation des couches** :
   - `vmm-gui` ne doit jamais appeler les API d'un hyperviseur (WHP, KVM).
   - Toute logique spécifique à l'hyperviseur doit résider dans `vmm-hypervisor`.

## Workflow Git

1. Créez une branche à partir de `main` (`feat/nom-fonctionnalite` ou `fix/nom-bug`).
2. Rédigez des commits clairs et atomiques.
3. Ouvrez une Pull Request en décrivant le contexte et les tests effectués.
