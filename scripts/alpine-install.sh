#!/bin/sh
# Installe Alpine sur /dev/vda depuis l'ISO « virt » (/dev/vdb), sans réseau.
# S'exécute dans la VM, à la place de l'init de l'initramfs.
#
# Le noyau reste sur l'hôte : Kernos le charge lui-même, sans passer par l'UEFI.

/bin/busybox mkdir -p /proc /sys /dev /iso /modloop /target /usr/bin /usr/sbin
/bin/busybox --install -s
export PATH=/usr/bin:/usr/sbin:/bin:/sbin
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev 2>/dev/null
exec </dev/ttyS0 >/dev/ttyS0 2>&1

fail() {
    echo "ECHEC : $1"
    poweroff -f
}

modprobe -a virtio_pci virtio_blk isofs loop squashfs ext4 || fail "pilotes"
[ -b /dev/vda ] || fail "disque absent"
# Ne jamais formater un disque qui contient deja quelque chose.
[ -z "$(blkid /dev/vda)" ] || fail "le disque n'est pas vide"
mount -t iso9660 -o ro /dev/vdb /iso || fail "ISO illisible"

apk_add() {
    root=$1
    shift
    apk add --quiet --root "$root" --initdb --no-network \
        --keys-dir /etc/apk/keys --repository /iso/apks "$@"
}

echo "Formatage du disque..."
apk_add / e2fsprogs || fail "outils ext4"
mkfs.ext4 -q -L alpine /dev/vda || fail "formatage"
mount -t ext4 /dev/vda /target || fail "montage"

echo "Installation du systeme..."
apk_add /target alpine-base e2fsprogs || fail "paquets"

echo "Copie des pilotes..."
mount -t squashfs -o ro,loop /iso/boot/modloop-virt /modloop || fail "modloop"
mkdir -p /target/lib/modules
cp -a "/modloop/modules/$(uname -r)" /target/lib/modules/ || fail "pilotes"

echo kernos >/target/etc/hostname
echo "/dev/vda / ext4 rw,relatime 0 1" >/target/etc/fstab
release=$(cut -d. -f1,2 /target/etc/alpine-release)
for repository in main community; do
    echo "https://dl-cdn.alpinelinux.org/alpine/v$release/$repository"
done >/target/etc/apk/repositories
# Pas encore d'ecran : la seule console est le port serie.
sed -i -e 's/^tty[1-6]:/#&/' -e '/ttyS0/d' /target/etc/inittab
echo "ttyS0::respawn:/sbin/getty -L 115200 ttyS0 xterm" >>/target/etc/inittab
cat >/target/etc/network/interfaces <<END
auto lo
iface lo inet loopback

auto eth0
iface eth0 inet dhcp
END

# Le noyau lit deja l'heure de l'hote au demarrage, et ne peut pas la changer.
printf 'clock="UTC"\nclock_hctosys="NO"\nclock_systohc="NO"\n' >/target/etc/conf.d/hwclock

# Dossier partage par Kernos, s'il y en a un.
mkdir -p /target/etc/local.d
cat >/target/etc/local.d/partage.start <<END
#!/bin/sh
mkdir -p /mnt/partage
mount -t virtiofs partage /mnt/partage 2>/dev/null || rmdir /mnt/partage
END
# Cartes reseau ajoutees ensuite dans Kernos : DHCP, sauf reglage contraire.
cat >/target/etc/local.d/cartes.start <<'END'
#!/bin/sh
for path in /sys/class/net/eth[1-9]; do
    [ -e "$path" ] || continue
    card=${path##*/}
    grep -q "^iface $card " /etc/network/interfaces ||
        printf '\niface %s inet dhcp\n' "$card" >>/etc/network/interfaces
    ifup "$card"
done
END
chmod +x /target/etc/local.d/partage.start /target/etc/local.d/cartes.start

enable() {
    for service in $2; do
        chroot /target rc-update -q add "$service" "$1" || fail "service $service"
    done
}
enable sysinit "devfs dmesg mdev hwdrivers"
enable boot "modules sysctl hostname bootmisc syslog networking"
enable default "local"
enable shutdown "mount-ro killprocs savecache"

umount /target || fail "demontage"
sync
echo "INSTALLATION REUSSIE"
poweroff -f
