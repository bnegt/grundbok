#!/bin/sh
# prov-tjanst.sh <grundbok-server>: provar grundbok.service med systemd och dess riktiga begränsningar.
# Kräver sudo och en dator där Grundbok inte redan är en tjänst, till exempel i CI.
set -eu
server=$1
cd "$(dirname "$0")"
enhet=/etc/systemd/system/grundbok.service
[ ! -e "$enhet" ] && [ ! -e /var/lib/grundbok ] || { echo "Grundbok är redan installerat som tjänst här"; exit 1; }
svar=$(mktemp)
trap 'rm -f "$svar"' EXIT
fel() { echo "FEL: $1"; cat "$svar"; sudo journalctl -u grundbok --no-pager -n 50; exit 1; }

token=gb_srv_prov_$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
sudo mkdir -p /etc/grundbok
echo "GRUNDBOK_TOKEN=$token" | sudo tee /etc/grundbok/grundbok.env > /dev/null
sudo install -m 755 "$server" /usr/local/bin/grundbok-server

aktor=
anropa() { # <väntad status> <metod> <sökväg> [data]
  status=$(curl -s -o "$svar" -w '%{http_code}' -X "$2" -H "Authorization: Bearer $token" ${aktor:+-H "X-Actor-Id: $aktor"} \
    -H "Content-Type: application/json" ${4:+-d "$4"} "http://127.0.0.1:8100/api/v1$3")
  [ "$status" = "$1" ] || fel "$2 $3 gav $status, inte $1"
}
starta() {
  sudo systemctl daemon-reload
  sudo systemctl restart grundbok
  for _ in $(seq 50); do
    if curl -s -o /dev/null http://127.0.0.1:8100/; then return 0; fi
    sleep 0.2
  done
  fel "tjänsten startar inte"
}
spara='{"command":"valj_ai_leverantor","payload":{"leverantor":"claude","modell":"claude-opus-5-6","api_nyckel":"sk-pahittad"}}'

# Den tidigare tjänstefilen utan plats för nyckeln: servern startar, och felet kommer när nyckeln ska sparas
sed -e '/GRUNDBOK_NYCKELFIL/d' -e '/^StateDirectoryMode=/d' -e 's/^StateDirectory=.*/StateDirectory=grundbok/' grundbok.service | sudo tee "$enhet" > /dev/null
starta
anropa 201 POST /auth/users '{"anvandarnamn":"prov","namn":"Prov","epost":"prov@example.se","losenord":"ett-langt-losenord"}'
aktor=1
anropa 201 POST /companies '{"user_id":1,"namn":"Prov","orgnr":"","form":"enskild","metod":"kontant","momsregistrerad":false,"momsperiod":null}'
anropa 400 POST /companies/1/commands "$spara"
grep -q GRUNDBOK_NYCKELFIL "$svar" || fel "felet säger inte hur man väljer en annan plats"

# Uppgraderingen
sudo cp grundbok.service "$enhet"
starta
anropa 200 GET /companies/1
anropa 201 POST /companies/1/commands "$spara"
nyckel=/var/lib/grundbok-nyckel/ai.key
[ "$(sudo stat -L -c '%a %s' "$nyckel")" = "600 32" ] || fel "nyckelfilen"
fore=$(sudo sha256sum "$nyckel")
starta
[ "$(sudo sha256sum "$nyckel")" = "$fore" ] || fel "nyckeln byttes vid omstarten"

# En ny installation
sudo systemctl stop grundbok
sudo rm -rf /var/lib/private/grundbok /var/lib/private/grundbok-nyckel /var/lib/grundbok /var/lib/grundbok-nyckel
aktor=
starta
anropa 201 POST /auth/users '{"anvandarnamn":"prov","namn":"Prov","epost":"prov@example.se","losenord":"ett-langt-losenord"}'

sudo systemctl stop grundbok
sudo rm -rf /var/lib/private/grundbok /var/lib/private/grundbok-nyckel /var/lib/grundbok /var/lib/grundbok-nyckel /etc/grundbok "$enhet"
sudo systemctl daemon-reload
echo "ok"
