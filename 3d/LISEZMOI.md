# Bibliothèques de l'accélération 3D

Kernos les charge seulement pour une VM dont l'accélération 3D est activée. Sauf la
dernière du tableau, elles viennent de MSYS2 (dépôt ucrt64,
<https://packages.msys2.org>), sans modification :

| Fichier | Projet | Licence |
| --- | --- | --- |
| `libvirglrenderer-1.dll` 1.3.0 | <https://gitlab.freedesktop.org/virgl/virglrenderer> | MIT |
| `libepoxy-0.dll` | <https://github.com/anholt/libepoxy> | MIT |
| `libwinpthread-1.dll` | <https://www.mingw-w64.org> | MIT et BSD |
| `libgcc_s_seh-1.dll` | <https://gcc.gnu.org> | GPL-3.0 avec exception |
| `libvirglrenderer-vulkan.dll` | <https://github.com/cmspam/winq-emu-virglrenderer>, branche `alpha10` | MIT |

virglrenderer exécute des commandes venues de la VM : à garder à jour. L'essai
`host_draws_and_refuses_hostile_commands` de `vmm-devices` vérifie une nouvelle version.

## La version pour Vulkan

`libvirglrenderer-vulkan.dll` remplace `libvirglrenderer-1.dll` pour une VM à qui l'on offre
Vulkan. C'est une version de virglrenderer adaptée à Windows par un tiers, corrigée par
[virglrenderer-vulkan.patch](virglrenderer-vulkan.patch) :

- ses événements sont créés, attendus et fermés sans passer par les fichiers du système C, qui
  arrêtait le programme ;
- l'imitation de dma-buf n'est plus active d'office : la carte NVIDIA plantait en dessinant avec.

Pour la refaire, dans MSYS2 (UCRT64), depuis le code de ce projet :

```sh
patch -p1 < virglrenderer-vulkan.patch
meson setup build --buildtype=release -Dvenus=true -Dvideo=true
ninja -C build
strip build/src/libvirglrenderer-1.dll
```

Les essais `vulkan_memory_is_shown_only_where_it_fits`, puis
`host_draws_and_refuses_hostile_commands` avec `KERNOS_VULKAN=1`, vérifient une nouvelle version.
