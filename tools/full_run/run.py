#!/usr/bin/env python3
"""Fullskaligt prov: bokför en hel datauppsättning genom Grundboks API och jämför med facit.

Kvittona läses av med en lokal modell. Datauppsättningen är oftast riktig bokföring och får aldrig ligga i repot.
Se README.md i samma katalog.
"""

from __future__ import annotations

import argparse
import base64
import collections
import datetime as dt
import json
import mimetypes
import os
import re
import secrets
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "clients/python"))
from grundbok_client import GrundbokClient, GrundbokError  # noqa: E402

ACTOR = 1
MARKER = "FULL-RUN.txt"


def pdf_to_jpeg(pdf: Path, target: Path, dpi: int) -> None:
    """För att jämföra med Grundboks egen PDF-läsning. Första och sista sidan läggs bredvid varandra."""
    with tempfile.TemporaryDirectory(dir=target.parent) as tmp:
        subprocess.run(["pdftoppm", "-r", str(dpi), "-jpeg", str(pdf), f"{tmp}/p"], check=True, capture_output=True)
        pages = sorted(Path(tmp).glob("p*.jpg"))
        if len(pages) == 1:
            pages[0].replace(target)
        else:
            subprocess.run(["magick", str(pages[0]), str(pages[-1]), "+append", str(target)], check=True)


def one_line_per_row(text: str) -> str:
    """Swedbanks sida ger text, datum, bokföringsdatum, belopp och saldo på var sin rad när den kopieras."""
    amount = r"[-−+]?\d[\d\s]*,\d{2}"
    rows = re.findall(rf"^(.+)\n(\d{{4}}-\d\d-\d\d)\n\d{{4}}-\d\d-\d\d\n({amount})\n({amount})$", text.replace("\r", ""), re.M)
    return "\n".join(f"{date}\t{name}\t{ore}\t{balance}" for name, date, ore, balance in rows)


def free_memory(model: str) -> None:
    """Ollamas cache växer till flera GB under många avläsningar. Laddar ur modellen när minnet börjar ta slut."""
    try:
        info = dict(line.split(":") for line in Path("/proc/meminfo").read_text().splitlines())
        if int(info["MemAvailable"].split()[0]) > 3_000_000:
            return
        host = os.environ.get("OLLAMA_HOST", "127.0.0.1:11434")
        url = host if "://" in host else f"http://{host}"
        body = json.dumps({"model": model, "keep_alive": 0}).encode()
        urllib.request.urlopen(urllib.request.Request(f"{url}/api/generate", body, {"Content-Type": "application/json"}), timeout=60).read()
    except (OSError, KeyError, ValueError):
        pass


class Run:
    def __init__(self, args: argparse.Namespace):
        self.args = args
        self.source = args.dataset
        self.data = json.loads((args.dataset / "dataset.json").read_text())
        self.out = args.out
        self.state_file = self.out / "state.json"
        self.state = json.loads(self.state_file.read_text()) if self.state_file.exists() else {}
        self.errors: list[dict] = self.state.setdefault("errors", [])
        self.client = GrundbokClient(f"http://127.0.0.1:{args.port}", self.token(), 1, timeout=900)

    def token(self) -> str:
        path = self.out / "token"
        if not path.exists():
            path.write_text(secrets.token_urlsafe(32))
        return path.read_text().strip()

    def save(self) -> None:
        tmp = self.state_file.with_suffix(".tmp")
        tmp.write_text(json.dumps(self.state, ensure_ascii=False, indent=1))
        tmp.replace(self.state_file)

    def get(self, path: str):
        return self.client._request("GET", f"/api/v1/companies/1{path}")

    def post(self, path: str, payload: dict):
        return self.client._request("POST", f"/api/v1/companies/1{path}", payload, actor_id=ACTOR)

    def do(self, command: str, _what: str = "", **payload):
        """Kör ett kommando. Med `_what` antecknas felet och körningen fortsätter."""
        try:
            return self.client.execute(command, payload, actor_id=ACTOR)
        except GrundbokError as e:
            if not _what:
                raise
            self.errors.append({"command": command, "what": _what, "status": e.status, "message": e.message})
            return None

    def step(self, name: str, func) -> None:
        if name in self.state.setdefault("done", []):
            return
        start = time.monotonic()
        func()
        self.state["done"].append(name)
        self.state.setdefault("seconds", {})[name] = round(time.monotonic() - start, 1)
        self.save()
        print(f"{name}: klart på {time.monotonic() - start:.0f} s", flush=True)

    # Steg

    def company(self) -> None:
        d, c = self.data, self.data["company"]
        password = secrets.token_urlsafe(9)
        (self.out / "login.txt").write_text(f"Användarnamn: demotest\nLösenord: {password}\n")
        self.client._request("POST", "/api/v1/auth/users", {
            "anvandarnamn": "demotest", "namn": "Demotest", "epost": "demotest@example.se", "losenord": password})
        self.client._request("POST", "/api/v1/companies", {
            "user_id": ACTOR, "namn": c["name"], "orgnr": c["orgnr"], "form": c["form"], "metod": c["method"],
            "momsregistrerad": True, "momsperiod": c["vat_period"]}, actor_id=ACTOR)
        self.do("satt_forsta_rakenskapsar", start=d["year"]["start"], slut=d["year"]["end"])
        for a in d["accounts"]:
            self.do("spara_kontoval", f"konto {a['konto']}", **{k: v for k, v in a.items() if v != ""})
        have = {b["konto_id"] for b in self.get("/bank/accounts")}
        for konto in d["bank_accounts"]:
            if konto not in have:
                self.do("lagg_till_bankkonto", f"bankkonto {konto}", konto=konto)
        year = self.get("/fiscal-years")[0]["id"]
        self.do("satt_ingaende_balans", ar_id=year, rader=d["opening"])
        for r in d["rules"]:
            self.do("skapa_bankregel", f"regel {r['innehaller']}", **r)
        self.do("valj_ai_leverantor", leverantor=self.args.provider, modell=self.args.model)

    def bank(self) -> None:
        year = self.data["year"]
        result = self.state["bank"] = []
        for f in self.data["bank_files"]:
            raw = (self.source / "bank" / f["file"]).read_bytes()
            try:
                text = raw.decode("utf-8-sig")
            except UnicodeDecodeError:
                text = raw.decode("cp1252")
            row = {"file": f["file"], "account": f["account"]}
            result.append(row)
            try:
                p = self.post("/bank/import/preview", {"format": f["format"], "konto": f["account"], "innehall": text})
                if f["import"] and not p["rader"]:
                    self.errors.append({"command": "bank/import/preview", "what": f["file"], "status": 200,
                                        "message": f"Ingen av {len(p['olasta'])} rader kunde läsas. Körningen gjorde om texten till en rad per händelse."})
                    text = one_line_per_row(text)
                    p = self.post("/bank/import/preview", {"format": f["format"], "konto": f["account"], "innehall": text})
                chosen = [r["rad"] for r in p["rader"] if not r["finns"] and not r.get("liknar") and year["start"] <= r["datum"] <= year["end"]]
                row |= {"rows": len(p["rader"]), "unread": len(p["olasta"]), "warnings": p["varningar"], "chosen": len(chosen),
                        "similar": sum(1 for r in p["rader"] if r.get("liknar"))}
                if not f["import"] or not chosen:
                    row["skipped"] = True
                    continue
                req = {"format": f["format"], "konto": f["account"], "innehall": text, "filnamn": f["original_name"], "valda": chosen}
                if f["format"] == "csv":
                    form, col = p["fil"], p["fil"]["kolumner"]
                    req |= {"delimiter": form["avgransare"], "rubrikrad": form["rubrikrad"], "datum_col": col["datum"],
                            "text_col": col["text"], "belopp_col": col["belopp"], "saldo_col": col["saldo"], "referens_col": col.get("referens")}
                r = self.post("/bank/import", req)
                row |= {"new": r["nya"], "duplicates": r["dubbletter"]}
            except GrundbokError as e:
                row["error"] = e.message
                self.errors.append({"command": "importera_bank", "what": f["file"], "status": e.status, "message": e.message})

    def check_bank_files(self) -> list[dict]:
        """Filer med rader som redan är inlästa, i andra format. Inget ska vara nytt, och fel konto ska ge en varning."""
        out = []
        for f in self.data.get("bank_checks", []):
            raw = (self.source / "bank" / f["file"]).read_bytes()
            row = {"file": f["file"]}
            out.append(row)
            kind = "csv"
            if raw[:4] == b"PK\x03\x04":
                kind, text = "xlsx", base64.b64encode(raw).decode()
            else:
                try:
                    text = raw.decode("utf-8-sig")
                except UnicodeDecodeError:
                    text = raw.decode("cp1252", errors="replace")
            try:
                right, wrong = (self.post("/bank/import/preview", {"format": kind, "konto": k, "innehall": text})
                                for k in (f["account"], f["wrong_account"]))
            except GrundbokError as e:
                row["result"] = f"nekas: {e.message}"
                continue
            new = sum(not x["finns"] and not x.get("liknar") for x in right["rader"])
            row["result"] = f"{len(right['rader'])} rader, {new} nya, varning på fel konto: {'ja' if wrong['varningar'] else 'NEJ'}"
        return out

    def upload(self) -> None:
        ids = self.state.setdefault("receipts", {})
        images = self.out / "images"
        images.mkdir(exist_ok=True)
        for r in self.data["receipts"][: self.args.limit]:
            if r["file"] in ids:
                continue
            src = self.source / "receipts" / r["file"]
            name = r["file"]
            if src.suffix.lower() == ".pdf" and self.args.pdf_as_image:
                name = src.stem + ".jpg"
                pdf_to_jpeg(src, images / name, self.args.dpi)
                src = images / name
            mime = mimetypes.guess_type(name)[0] or "application/octet-stream"
            try:
                ids[r["file"]] = self.client.upload_receipt(name, src.read_bytes(), mime, actor_id=ACTOR)["id"]
            except GrundbokError as e:
                self.errors.append({"command": "upload", "what": r["file"], "status": e.status, "message": e.message})
            self.save()

    def read(self) -> None:
        reads = self.state.setdefault("reads", {})
        todo = [(f, i) for f, i in self.state["receipts"].items() if f not in reads or not reads[f]["ok"]]
        for n, (file, rid) in enumerate(todo, 1):
            start = time.monotonic()
            before = len(self.errors)
            if self.args.provider == "ollama":
                free_memory(self.args.model)
            for attempt in range(3):
                del self.errors[before:]
                self.do("las_av_underlag", file, underlag_id=rid)
                # Modellen kan starta om. Andra fel hör till underlaget och ska synas direkt.
                if len(self.errors) == before or "Ingen kontakt" not in self.errors[-1]["message"]:
                    break
                time.sleep(20 * (attempt + 1))
            reads[file] = {"seconds": round(time.monotonic() - start, 1), "ok": len(self.errors) == before}
            self.save()
            print(f"läst {n}/{len(todo)}: {file} {reads[file]['seconds']} s {'' if reads[file]['ok'] else 'FEL'}", flush=True)

    def bookable(self) -> tuple[list[dict], list[tuple[dict, str]]]:
        """Delar upp de avlästa kvittona i sådana som kan bokföras och sådana som en person måste titta på."""
        year, ok, review, seen = self.data["year"], [], [], {}
        for u in sorted(self.get("/receipts"), key=lambda u: u["id"]):
            if u["status"] != "klar" and u["status"] != "ny":
                continue
            konto = json.loads(u["tolkning"] or "{}").get("kontoforslag")
            key = (u["datum"], u["total_ore"])
            why = ("inte avläst" if u["status"] == "ny" else
                   "varning: " + "; ".join(w[1] for w in json.loads(u["varningar"])) if json.loads(u["varningar"] or "[]") else
                   "belopp eller datum saknas" if not u["total_ore"] or not u["datum"] else
                   "datumet ligger utanför året" if not year["start"] <= u["datum"] <= year["end"] else
                   "inget konto föreslogs" if not konto else
                   f"samma datum och belopp som underlag {seen[key]}" if key in seen else "")
            if why:
                review.append((u, why))
            else:
                seen[key] = u["id"]
                ok.append(u | {"konto": konto})
        return ok, review

    def suggestions(self) -> list[dict]:
        return self.get("/bank/suggestions")

    def book_receipt(self, u: dict, **payment):
        return self.do("bokfor_underlag", u["filnamn"], underlag_id=u["id"], leverantor=u["leverantor"] or "Okänd",
                       text=u["beskrivning"] or u["leverantor"] or u["filnamn"], kostnadskonto=u["konto"],
                       total_ore=u["total_ore"], moms_ore=u["moms_ore"], **payment)

    def book(self) -> None:
        count = self.state["booked"] = collections.Counter()
        ok, _ = self.bookable()
        by_id = {u["id"]: u for u in ok}
        for u in ok:
            self.do("spara_underlag_uppgifter", u["filnamn"], underlag_id=u["id"], konto=u["konto"])

        # 1. Överföringar mellan egna konton: bokförs en gång, båda bankraderna kopplas
        used: set[int] = set()
        for s in self.suggestions():
            row = s["bankrad"]
            f = next((f for f in s["forslag"] if f["slag"] == "flytt" and f["sakert"]), None)
            if f and row["id"] not in used:
                v = self.do("bokfor_bankrad", row["text"], bankrad_id=row["id"], motkonto=f["konto"], text=f["text"],
                            motpart=self.data["company"]["name"])
                if v:
                    vid = self.voucher_id(v)
                    self.do("koppla_bankrad", row["text"], bankrad_id=f["id"], verifikation_id=vid)
                    used |= {row["id"], f["id"]}
                    count["överföringar mellan egna konton"] += 1

        # 2. Kvitton som har en bankrad med samma belopp
        for s in self.suggestions():
            f = s["forslag"][0]
            if f["slag"] == "kvitto" and f["sakert"] and f["id"] in by_id:
                row, u = s["bankrad"], by_id.pop(f["id"])
                if self.book_receipt(u, datum=row["datum"], bankrad_id=row["id"]):
                    count["kvitton mot bankrad"] += 1

        # 3. Sparade regler
        for s in self.suggestions():
            r, row = s["regel"], s["bankrad"]
            if r and self.do("bokfor_bankrad", row["text"], bankrad_id=row["id"], motkonto=r["konto_id"],
                             text=r["namn"] or row["text"], motpart=r["motpart"] or row["text"]):
                count["bankrader enligt regel"] += 1

        # 4. Det en person valde för bankrader utan kvitto
        left = collections.defaultdict(list)
        for d in self.data["bank_decisions"]:
            left[d["account"], d["ore"]].append(d)
        imports = {i["id"]: i["konto_id"] for i in self.get("/bank/imports")}
        for row in self.get("/bank/transactions"):
            # Facit kan ha köpdagen och banken bokföringsdagen, så några dagar får skilja
            days = lambda d: abs((dt.date.fromisoformat(d["date"]) - dt.date.fromisoformat(row["datum"])).days)  # noqa: E731, B023
            choices = left[imports[row["imp_id"]], row["ore"]]
            d = min(choices, key=days, default=None)
            if row["status"] != "ny" or not d or days(d) > 5:
                continue
            choices.remove(d)
            common = {"text": d["text"], "motpart": d["counterparty"]}
            if len(d["lines"]) == 1:
                done = self.do("bokfor_bankrad", row["text"], bankrad_id=row["id"], motkonto=d["lines"][0]["konto"], **common)
            else:
                v = self.do("bokfor_verifikation", row["text"], datum=row["datum"], kalla="bank", **common,
                            rader=[{"konto": d["account"], "ore": row["ore"]}, *d["lines"]])
                done = v and self.do("koppla_bankrad", row["text"], bankrad_id=row["id"], verifikation_id=self.voucher_id(v))
            count["bankrader enligt personens val"] += bool(done)

        # 5. Övriga kvitton: betalda privat
        for u in by_id.values():
            if self.book_receipt(u, datum=u["datum"], betalt_med="privat"):
                count["kvitton betalda privat"] += 1

    @staticmethod
    def voucher_id(result: dict) -> int:
        """Kommandosvaret har verifikationen direkt, eller under `result`."""
        for part in (result, result.get("result")):
            if isinstance(part, dict) and isinstance(part.get("verifikation"), dict):
                v = part["verifikation"]
                return (v.get("verifikation") or v)["id"]
        raise SystemExit(f"Okänt svar: {list(result)}")

    def attach(self) -> None:
        """Originalets PDF läggs till på verifikationen, eftersom det var en bild som lästes av."""
        if not self.args.pdf_as_image:
            return
        original = {i: f for f, i in self.state["receipts"].items() if f.endswith(".pdf")}
        n = 0
        for v in self.vouchers():
            for u in self.get(f"/vouchers/{v['id']}")["underlag"]:
                file = original.pop(u["id"], None)
                if not file:
                    continue
                try:
                    data = (self.source / "receipts" / file).read_bytes()
                    new = self.client.upload_receipt(file, data, "application/pdf", actor_id=ACTOR)["id"]
                except GrundbokError as e:
                    self.errors.append({"command": "upload", "what": file, "status": e.status, "message": e.message})
                    continue
                n += self.do("koppla_underlag", file, verifikation_id=v["id"], underlag_id=new) is not None
        self.state["originals_attached"] = n

    def vouchers(self) -> list[dict]:
        out: list[dict] = []
        while batch := self.client.vouchers(limit=100, offset=len(out)):
            out += batch
        return out

    # Jämförelse

    def compare(self) -> dict:
        receipts = {u["id"]: u for u in self.get("/receipts")}
        accounts_used: dict[int, set[int]] = {}
        vouchers = self.vouchers()
        balance: collections.Counter = collections.Counter({r["konto"]: r["ore"] for r in self.data["opening"]})
        for v in vouchers:
            full = self.get(f"/vouchers/{v['id']}")
            for r in full["rader"]:
                balance[r["konto_id"]] += r["ore"]
            for u in full["underlag"]:
                accounts_used[u["id"]] = {r["konto_id"] for r in full["rader"]}
        rows, hits = [], collections.Counter()
        for r in self.data["receipts"]:
            rid, want = self.state["receipts"].get(r["file"]), r["expected"]
            if not rid:
                continue
            u = receipts[rid]
            suggested = json.loads(u["tolkning"] or "{}").get("kontoforslag")
            cost = {x["konto"] for x in want["lines"]} or {want["account"]}
            share = want.get("share")
            if share:
                # Bara en del av fakturan hör till företaget. Facit har den delen, och betalningsdagen i stället för fakturadagen
                near = lambda read, part: read is not None and abs(round(read * share) - part) <= 1  # noqa: E731, B023
                check = {"belopp": near(u["total_ore"], want["total_ore"]), "datum": True, "moms": near(u["moms_ore"], want["vat_ore"])}
            else:
                check = {"belopp": u["total_ore"] == want["total_ore"], "datum": u["datum"] == want["date"], "moms": u["moms_ore"] == want["vat_ore"]}
            check["konto"] = suggested in cost
            if want["attachment_only"]:
                hits["bilagor"] += 1
                hits["bilagor som bokfördes"] += rid in accounts_used
            else:
                hits["kvitton"] += 1
                hits.update(k for k, v in check.items() if v)
                hits["allt rätt"] += all(check.values())
            rows.append({"file": r["file"], "status": u["status"], "booked": rid in accounts_used, "check": check, "attachment_only": want["attachment_only"],
                         "read": {k: u[k] for k in ("leverantor", "datum", "total_ore", "moms_ore", "varningar")} | {"konto": suggested}, "expected": want})
        _, review = self.bookable()
        expected = {int(k): v for k, v in self.data["expected_balances"].items()}
        def attempt(path):
            try:
                return self.get(path)
            except GrundbokError as e:
                self.errors.append({"command": "GET", "what": path, "status": e.status, "message": e.message})
                return None
        year = self.get("/fiscal-years")[0]["id"]
        checks = {name: attempt(path) for name, path in {
            "kontroll": "/checks", "filer": "/files/check", "hinder för årsavslut": f"/closing/checks?ar_id={year}",
            "köp utan kvitto": "/bank/missing-receipts", "insättningar utan underlag": "/bank/missing-deposit-docs",
            "egna uttag utan köp": "/bank/unmatched-withdrawals", "reskontra": "/ledger/reconcile",
            "moms": f"/reports/vat?fran={self.data['year']['start']}&tom={self.data['year']['end']}",
            "k1": f"/closing/k1?ar_id={year}"}.items()}
        try:
            checks["sie-byte"] = len(self.client.sie4(year))
        except GrundbokError as e:
            self.errors.append({"command": "GET", "what": "sie4", "status": e.status, "message": e.message})
        return {"vouchers": len(vouchers), "hits": hits, "bank_checks": self.check_bank_files(), "receipts": rows, "checks": checks,
                "review": [{"id": u["id"], "file": u["filnamn"], "why": why} for u, why in review],
                "bank_left": [r for r in self.get("/bank/transactions") if r["status"] == "ny"],
                "balances": [{"konto": k, "run": balance[k], "expected": expected.get(k, 0)} for k in sorted({*balance, *expected}) if balance[k] or expected.get(k)]}

    def report(self) -> None:
        r = self.compare()
        self.state["summary"] = {"vouchers": r["vouchers"], "hits": r["hits"]}
        (self.out / "result.json").write_text(json.dumps(r, ensure_ascii=False, indent=1))
        kr = lambda ore: "–" if ore is None else f"{ore / 100:.2f}"  # noqa: E731
        h, lines = r["hits"], ["# Fullskaligt prov", "", f"Kört {dt.datetime.now():%Y-%m-%d %H:%M} med {self.args.provider}, {self.args.model}.", ""]
        lines += [f"- Verifikationer: {r['vouchers']}"] + [f"- {k}: {v}" for k, v in self.state["booked"].items()]
        lines += [f"- Väntar på granskning: {len(r['review'])} underlag", f"- Bankrader kvar: {len(r['bank_left'])}", f"- Fel: {len(self.errors)}", "", "## Avläsningen mot facit", ""]
        lines += [f"- {k}: {h[k]} av {h['kvitton']}" for k in ("belopp", "datum", "moms", "konto", "allt rätt")]
        lines += [f"- bilagor som bokfördes av misstag: {h['bilagor som bokfördes']} av {h['bilagor']}", "", "## Fel", ""]
        lines += [f"- `{e['command']}` {e['what']}: {e['status']} {e['message']}" for e in self.errors] or ["Inga."]
        lines += ["", "## Bankfiler i andra format", ""] + [f"- {x['file']}: {x['result']}" for x in r["bank_checks"]]
        lines += ["", "## Väntar på granskning", ""] + [f"- {x['file']}: {x['why']}" for x in r["review"]]
        lines += ["", "## Avläsningar som skiljer sig", "", "| Fil | Fel i | Läst | Facit |", "|---|---|---|---|"]
        for x in r["receipts"]:
            bad = [k for k, v in x["check"].items() if not v]
            if bad and not x["attachment_only"]:
                a, b = x["read"], x["expected"]
                cost = "/".join(str(z["konto"]) for z in b["lines"]) or b["account"]
                lines.append(f"| {x['file']} | {', '.join(bad)} | {a['datum']} {kr(a['total_ore'])} moms {kr(a['moms_ore'])} {a['konto']} | {b['date']} {kr(b['total_ore'])} moms {kr(b['vat_ore'])} {cost} |")
        lines += ["", "## Saldon", "", "| Konto | Körningen | Facit | Skillnad |", "|---|---:|---:|---:|"]
        lines += [f"| {b['konto']} | {kr(b['run'])} | {kr(b['expected'])} | {kr(b['run'] - b['expected'])} |" for b in r["balances"]]
        (self.out / "report.md").write_text("\n".join(lines) + "\n")
        self.save()
        print("\n".join(lines[:22]))
        print(f"Rapport: {self.out / 'report.md'}")

    def run(self) -> None:
        for name in ("company", "bank", "upload", "read", "book", "attach"):
            self.step(name, getattr(self, name))
            if name == self.args.until:
                return
        self.report()


def wait_for(port: int, server: subprocess.Popen) -> None:
    for _ in range(100):
        if server.poll() is not None:
            raise SystemExit("Servern startade inte, se server.log")
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=1)
            return
        except OSError:
            time.sleep(0.2)
    raise SystemExit("Servern svarar inte")


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--dataset", type=Path, required=True, help="katalog med dataset.json, receipts/ och bank/")
    p.add_argument("--out", type=Path, required=True, help="katalog för körningen; finns den fortsätter körningen där den slutade")
    p.add_argument("--server", type=Path, default=REPO / "target/release/grundbok-server")
    p.add_argument("--port", type=int, default=8102)
    p.add_argument("--provider", default="ollama", choices=["ollama", "strata", "lmstudio", "vllm"], help="bara lokala")
    p.add_argument("--model", default="qwen3-vl:8b")
    p.add_argument("--limit", type=int, help="ta bara med de första kvittona")
    p.add_argument("--dpi", type=int, default=150, help="upplösning för --pdf-as-image")
    p.add_argument("--until", choices=["company", "bank", "upload", "read", "book", "attach"], help="stanna efter steget")
    p.add_argument("--pdf-as-image", action="store_true", help="gör om PDF till bild först, för att jämföra med Grundboks egen läsning")
    args = p.parse_args()
    os.umask(0o077)
    args.dataset, args.out = args.dataset.resolve(), args.out.resolve()
    if REPO in args.out.parents or REPO in args.dataset.parents:
        raise SystemExit("Datan får inte ligga i repot, som är publikt")
    if args.out.exists() and any(args.out.iterdir()) and not (args.out / MARKER).exists():
        raise SystemExit(f"{args.out} innehåller något annat än en körning")
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / MARKER).write_text("Fullskaligt prov av Grundbok. Inte den riktiga bokföringen.\n")
    run = Run(args)
    with (args.out / "server.log").open("ab") as log:
        server = subprocess.Popen(
            [args.server, "--local", "--bind", f"127.0.0.1:{args.port}", "--data-dir", args.out / "data"],
            env=os.environ | {"GRUNDBOK_TOKEN": run.client.token}, stdout=log, stderr=log)
        try:
            wait_for(args.port, server)
            run.run()
        finally:
            run.save()
            server.terminate()
            server.wait(20)


if __name__ == "__main__":
    main()
