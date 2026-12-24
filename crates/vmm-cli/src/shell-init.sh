#!/bin/sh
# Premier processus de la VM : prépare le strict nécessaire, puis ouvre un
# shell sur le port série. Ajouté à l'initramfs par `vmm-cli boot --shell`.

/bin/busybox mkdir -p /proc /sys /dev /tmp /run /root /usr/bin /usr/sbin
/bin/busybox --install -s
export PATH=/usr/bin:/usr/sbin:/bin:/sbin HOME=/root TERM=xterm

mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev 2>/dev/null
hostname kernos

# Ce script est PID 1 : sans init complet, seul l'arrêt forcé fonctionne.
cat >/root/.shrc <<'EOF'
alias poweroff='poweroff -f'
alias reboot='reboot -f'
alias halt='poweroff -f'
PS1='\w # '
EOF
export ENV=/root/.shrc

cd /root
# Une nouvelle session fait du port série le terminal de contrôle (Ctrl+C).
setsid sh -c 'exec sh -i </dev/ttyS0 >/dev/ttyS0 2>&1'
poweroff -f
