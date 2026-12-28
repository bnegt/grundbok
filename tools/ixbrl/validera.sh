#!/bin/sh
# Validerar årsredovisningar i iXBRL med Arelle mot taxonomipaketet, utan nätverk.
#
#   mkdir /tmp/ixbrl && GRUNDBOK_IXBRL_UT=/tmp/ixbrl cargo test -p grundbok-core --test ixbrl
#   tools/ixbrl/validera.sh <taxonomipaket.zip> /tmp/ixbrl/*.xhtml
#
# Kräver Arelle (pip install arelle-release). Ange en annan Python med ARELLE_PYTHON.
# Paketet "K2 AB 2024-09-12" hämtas på taxonomier.se i en vanlig webbläsare.
set -eu
[ $# -ge 2 ] || { sed -n '2,8p' "$0"; exit 2; }
paket=$1; shift
[ -f "$paket" ] || { echo "$paket finns inte"; exit 2; }
fel=0
for fil in "$@"; do
    ut=$("${ARELLE_PYTHON:-python3}" -I -m arelle.CntlrCmdLine --internetConnectivity offline --packages "$paket" \
        --file "$fil" --validate --calc c10 --logFormat '[%(messageCode)s] %(message)s' 2>&1) || fel=1
    # Utan "validated" har filen inte lästs, och då är den inte godkänd
    if echo "$ut" | grep -q '^\[info\] validated' && ! echo "$ut" | grep -v '^\[info\]' | grep -q .; then
        echo "OK   $fil"
    else
        echo "FEL  $fil"; echo "$ut" | grep -v '^\[info\]' || echo "Filen validerades inte"
        fel=1
    fi
done
exit $fel
