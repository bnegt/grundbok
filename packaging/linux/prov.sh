#!/bin/sh
# prov.sh <grundbok>: startar programmet som från programmenyn, öppnar det en gång till, avslutar från webben och
# prövar en upptagen port. Hemkatalogen är tillfällig och webbläsaren är utbytt mot en som bara antecknar adressen.
set -eu
program=$1
prov=$(mktemp -d)
pid=
annan=
trap 'kill $pid $annan 2>/dev/null || true; rm -rf "$prov"' EXIT
fel() { echo "FEL: $1"; cat "$data/grundbok.log" 2>/dev/null || true; exit 1; }
vanta() { for _ in $(seq 100); do if eval "$1"; then return 0; fi; sleep 0.2; done; fel "väntade förgäves på: $1"; }

mkdir "$prov/bin" "$prov/hem"
printf '#!/bin/sh\necho "$1" >> "%s/oppnat"\n' "$prov" > "$prov/bin/xdg-open"
chmod +x "$prov/bin/xdg-open"
export PATH="$prov/bin:$PATH" HOME="$prov/hem"
unset XDG_DATA_HOME
data="$HOME/.local/share/grundbok"
port=8137
bas="http://127.0.0.1:$port"
touch "$prov/oppnat"

"$program" --port $port & pid=$!
vanta '[ "$(cat "$prov/oppnat")" = "$bas/" ]'
[ "$(stat -c %a "$data")" = 700 ] || fel "andra kan läsa datakatalogen"

"$program" --port $port || fel "en andra start ska bara öppna webbläsaren"
vanta '[ "$(wc -l < "$prov/oppnat")" = 2 ]'
[ ! -e "$data/grundbok.forra.log" ] || fel "den andra starten rörde loggen"

anropa() { curl -s -o "$prov/svar" -w '%{http_code}' -b "$prov/kakor" -c "$prov/kakor" -H "Origin: $bas" -X POST "$@"; }
[ "$(anropa "$bas/api/v1/app/quit")" = 401 ] || fel "den som inte är inloggad fick avsluta"
[ "$(anropa -H 'Content-Type: application/json' -d '{"anvandarnamn":"prov","losenord":"ett-langt-losenord"}' "$bas/api/v1/auth/setup")" = 200 ] || fel "första användaren"
grep -q '"kan_avslutas":true' "$prov/svar" || fel "går inte att avsluta från webben"
# En öppen händelseström får inte hindra avslutet
foretag='{"user_id":1,"namn":"Prov","orgnr":"","form":"enskild","metod":"kontant","momsregistrerad":false,"momsperiod":null}'
[ "$(anropa -H 'Content-Type: application/json' -d "$foretag" "$bas/api/v1/companies")" = 201 ] || fel "företaget: $(cat "$prov/svar")"
curl -svN -b "$prov/kakor" "$bas/api/v1/companies/1/events" > /dev/null 2> "$prov/strom" &
vanta 'grep -qi "text/event-stream" "$prov/strom"'
[ "$(anropa "$bas/api/v1/app/quit")" = 204 ] || fel "avsluta"
wait $pid || fel "programmet avslutades med fel"
pid=
[ -s "$data/grundbok.sqlite3" ] || fel "databasen saknas"

python3 -m http.server --bind 127.0.0.1 $port > /dev/null 2>&1 & annan=$!
vanta 'curl -s "$bas" > /dev/null'
if "$program" --port $port 2> /dev/null; then fel "startade på en upptagen port"; fi
grep -q "annat program använder port $port" "$data/fel.html" || fel "felsidan saknas"
vanta '[ "$(tail -n 1 "$prov/oppnat")" = "$data/fel.html" ]'
echo "ok"
