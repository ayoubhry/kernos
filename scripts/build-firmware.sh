#!/bin/bash
# Compile le firmware UEFI de Kernos dans une VM Alpine de 24 Gio, avec Internet et
# un dossier partagé où il range le résultat. Rien à lancer pour utiliser Kernos :
# le résultat est déjà dans crates/vmm-core/firmware.
#
# C'est EDK2 pour Cloud Hypervisor (licence BSD-2-Clause-Patent), avec la puce TPM et
# le démarrage sécurisé. À chaque démarrage, il copie en mémoire les clés que Kernos
# lui montre à l'adresse KEYS ; sans elles, le démarrage sécurisé est inactif.
set -e
output=${1:-/mnt/partage}
version=ch-97eeb7b09
KEYS=0xFFC00000

apk add -q --no-progress bash build-base git python3 py3-pip nasm iasl util-linux-dev \
    linux-headers perl openssl
[ -d /root/edk2 ] ||
    git clone -q --depth 1 -b $version https://github.com/cloud-hypervisor/edk2 /root/edk2
cd /root/edk2
git submodule update -q --init --depth 1 -- \
    BaseTools/Source/C/BrotliCompress/brotli \
    CryptoPkg/Library/MbedTlsLib/mbedtls \
    CryptoPkg/Library/OpensslLib/openssl \
    MdeModulePkg/Library/BrotliCustomDecompressLib/brotli \
    MdePkg/Library/MipiSysTLib/mipisyst \
    SecurityPkg/DeviceSecurity/SpdmLib/libspdm

git checkout -q -- OvmfPkg
sed -i -e "/PcdOvmfFlashNvStorageVariableBase *= *\\$/s/= .*/= $KEYS/" \
    -e "/PcdCfvBase /s/= .*/= $KEYS/" OvmfPkg/CloudHv/CloudHvDefines.fdf.inc
git diff

make -j"$(nproc)" -C BaseTools >/dev/null
. ./edksetup.sh BaseTools
build -q -n "$(nproc)" -a X64 -t GCC -b RELEASE -p OvmfPkg/CloudHv/CloudHvX64.dsc \
    -D SECURE_BOOT_ENABLE=TRUE -D TPM2_ENABLE=TRUE -D TPM1_ENABLE=FALSE -D BUILD_SHELL=FALSE

cat License.txt CryptoPkg/Library/OpensslLib/openssl/LICENSE.txt >"$output/LICENSE.txt"

# Clés de Microsoft, et une clé de plateforme dont la moitié secrète est jetée.
python3 -m venv /root/python
# Sans ses dépendances : l'une, inutile ici, ne se compile pas sous Alpine.
/root/python/bin/pip install -q --no-deps virt-firmware cryptography cffi pycparser pefile
apk fetch -q --stdout ovmf | tar -xzf - -C /root
vars=$(find /root/usr -name 'OVMF_VARS*.fd' -size 528k | head -1)
/root/python/bin/virt-fw-vars --input "$vars" --output /root/vars.fd \
    --enroll-generate Kernos --secure-boot
/root/python/bin/virt-fw-vars --input /root/vars.fd --print

python3 - "$output" <<'END'
import sys, zlib
firmware = open("/root/edk2/Build/CloudHvX64/RELEASE_GCC/FV/CLOUDHV.fd", "rb").read()
# Le firmware ne lit que la zone des variables, avant celles de secours.
keys = open("/root/vars.fd", "rb").read()[:0x40000]
for name, data in [("uefi", firmware), ("cles", keys)]:
    packer = zlib.compressobj(9, zlib.DEFLATED, -15)
    packed = packer.compress(data) + packer.flush()
    open(f"{sys.argv[1]}/{name}.deflate", "wb").write(packed)
    print(name, len(data), len(packed))
END