# Bibliothèques de l'accélération 3D

Kernos les charge seulement pour une VM dont l'accélération 3D est activée. Elles
viennent de MSYS2 (dépôt ucrt64, <https://packages.msys2.org>), sans modification :

| Fichier | Projet | Licence |
| --- | --- | --- |
| `libvirglrenderer-1.dll` 1.3.0 | <https://gitlab.freedesktop.org/virgl/virglrenderer> | MIT |
| `libepoxy-0.dll` | <https://github.com/anholt/libepoxy> | MIT |
| `libwinpthread-1.dll` | <https://www.mingw-w64.org> | MIT et BSD |
| `libgcc_s_seh-1.dll` | <https://gcc.gnu.org> | GPL-3.0 avec exception |

virglrenderer exécute des commandes venues de la VM : à garder à jour. L'essai
`host_draws_and_refuses_hostile_commands` de `vmm-devices` vérifie une nouvelle version.
