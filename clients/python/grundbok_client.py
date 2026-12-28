"""Tunn, beroendefri Python-klient för att anropa `grundbok-server` från t.ex. Django eller andra Python-ramverk."""

from __future__ import annotations

import json
import urllib.error
import urllib.parse
import urllib.request
import uuid
from typing import Any


class GrundbokError(Exception):
    def __init__(self, status: int, message: str):
        super().__init__(message)
        self.status = status
        self.message = message


class GrundbokClient:
    """HTTP-klient mot grundbok-server med stöd för X-Actor och Idempotency-Key."""

    def __init__(self, base_url: str, token: str, company_id: int, timeout: float = 15.0):
        self.base_url = base_url.rstrip("/")
        self.token = token
        self.company_id = company_id
        self.timeout = timeout

    def _send(self, req: urllib.request.Request) -> Any:
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                raw = resp.read()
                if resp.headers.get_content_type() == "application/json":
                    return json.loads(raw.decode("utf-8"))
                return raw
        except urllib.error.HTTPError as e:
            body = e.read().decode("utf-8", errors="replace")
            try:
                msg = json.loads(body).get("fel", body)
            except Exception:
                msg = body
            raise GrundbokError(e.code, msg) from e

    def _request(
        self,
        method: str,
        path: str,
        payload: dict[str, Any] | None = None,
        *,
        actor_id: int | None = None,
        actor_name: str | None = None,
        idempotency_key: str | None = None,
    ) -> Any:
        url = f"{self.base_url}{path}"
        data = json.dumps(payload).encode("utf-8") if payload is not None else None
        headers = {
            "Authorization": f"Bearer {self.token}",
            "Accept": "application/json",
        }
        if data is not None:
            headers["Content-Type"] = "application/json"
        if actor_id is not None:
            headers["X-Actor-Id"] = str(actor_id)
        if actor_name:
            headers["X-Actor-Name"] = actor_name
        if idempotency_key:
            headers["Idempotency-Key"] = idempotency_key

        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        return self._send(req)

    def accounts(self) -> list[dict[str, Any]]:
        return self._request("GET", f"/api/v1/companies/{self.company_id}/accounts")

    def vouchers(
        self, ar_id: int | None = None, *, q: str = "", limit: int | None = None, offset: int | None = None
    ) -> list[dict[str, Any]]:
        """Årets verifikationer, den senaste först. `q` söker i text, motpart, hänvisning, nummer och belopp."""
        fields = (("ar_id", ar_id), ("q", q or None), ("limit", limit), ("offset", offset))
        query = urllib.parse.urlencode({k: v for k, v in fields if v is not None})
        return self._request("GET", f"/api/v1/companies/{self.company_id}/vouchers{'?' + query if query else ''}")

    def voucher(self, voucher_id: int) -> dict[str, Any]:
        """En verifikation med rader, underlag och rättelser."""
        return self._request("GET", f"/api/v1/companies/{self.company_id}/vouchers/{voucher_id}")

    def commands(self) -> list[dict[str, Any]]:
        """Hämtar katalogen över alla stödda kommandon."""
        return self._request("GET", "/api/v1/commands")

    def execute(
        self,
        command: str,
        payload: dict[str, Any],
        *,
        dry_run: bool = False,
        actor_id: int | None = None,
        actor_name: str | None = None,
        idempotency_key: str | None = None,
    ) -> dict[str, Any]:
        """Skickar ett kommando genom Grundboks gemensamma kommandokanal (`POST /commands`)."""
        q = "?dry_run=true" if dry_run else ""
        return self._request(
            "POST",
            f"/api/v1/companies/{self.company_id}/commands{q}",
            {"command": command, "payload": payload},
            actor_id=actor_id,
            actor_name=actor_name,
            idempotency_key=idempotency_key,
        )

    def book_voucher(
        self,
        *,
        datum: str,
        text: str,
        motpart: str,
        rader: list[dict[str, int]],
        hanvisning: str = "",
        kalla: str = "manuell",
        underlag_ids: list[int] | None = None,
        dry_run: bool = False,
        actor_id: int | None = None,
        actor_name: str | None = None,
        idempotency_key: str | None = None,
    ) -> dict[str, Any]:
        return self.execute(
            "bokfor_verifikation",
            {
                "datum": datum,
                "text": text,
                "motpart": motpart,
                "hanvisning": hanvisning,
                "kalla": kalla,
                "rader": rader,
                "underlag_ids": underlag_ids or [],
            },
            dry_run=dry_run,
            actor_id=actor_id,
            actor_name=actor_name,
            idempotency_key=idempotency_key,
        )

    def income_statement(self, ar_id: int | None = None) -> dict[str, Any]:
        q = f"?ar_id={ar_id}" if ar_id else ""
        return self._request("GET", f"/api/v1/companies/{self.company_id}/reports/income-statement{q}")

    def balance_sheet(self, ar_id: int | None = None) -> dict[str, Any]:
        q = f"?ar_id={ar_id}" if ar_id else ""
        return self._request("GET", f"/api/v1/companies/{self.company_id}/reports/balance-sheet{q}")

    def general_ledger(self, ar_id: int | None = None, konto: int | None = None) -> list[dict[str, Any]]:
        q = urllib.parse.urlencode({k: v for k, v in (("ar_id", ar_id), ("konto", konto)) if v is not None})
        return self._request(
            "GET", f"/api/v1/companies/{self.company_id}/reports/general-ledger{'?' + q if q else ''}"
        )

    def fiscal_years(self) -> list[dict[str, Any]]:
        """Räkenskapsåren, det senaste först."""
        return self._request("GET", f"/api/v1/companies/{self.company_id}/fiscal-years")

    def upload_receipt(
        self,
        filename: str,
        data: bytes,
        mime: str = "application/pdf",
        *,
        actor_id: int | None = None,
        actor_name: str | None = None,
    ) -> dict[str, Any]:
        """Laddar upp ett kvitto/underlag direkt till Grundbok (sparas atomiskt med SHA-256)."""
        boundary = f"----GrundbokBoundary{uuid.uuid4().hex}"
        clean = filename.replace("\r", "").replace("\n", "")
        escaped = clean.replace("\\", "\\\\").replace('"', '\\"')
        encoded = urllib.parse.quote(clean, safe="")
        body = (
            f"--{boundary}\r\n"
            f'Content-Disposition: form-data; name="file"; filename="{escaped}"; filename*=UTF-8\'\'{encoded}\r\n'
            f"Content-Type: {mime}\r\n\r\n"
        ).encode("utf-8") + data + f"\r\n--{boundary}--\r\n".encode("utf-8")
        headers = {
            "Authorization": f"Bearer {self.token}",
            "Accept": "application/json",
            "Content-Type": f"multipart/form-data; boundary={boundary}",
        }
        if actor_id is not None:
            headers["X-Actor-Id"] = str(actor_id)
        if actor_name:
            headers["X-Actor-Name"] = actor_name
        req = urllib.request.Request(
            f"{self.base_url}/api/v1/companies/{self.company_id}/receipts",
            data=body,
            headers=headers,
            method="POST",
        )
        return self._send(req)

    def download_receipt(self, receipt_id: int) -> bytes:
        """Hämtar ett SHA-256-verifierat underlag från Grundbok."""
        return self._request("GET", f"/api/v1/companies/{self.company_id}/receipts/{receipt_id}/download")

    def sie4(self, ar_id: int | None = None) -> bytes:
        q = f"?ar_id={ar_id}" if ar_id else ""
        return self._request("GET", f"/api/v1/companies/{self.company_id}/reports/sie4{q}")

    def subscribe_events(self):
        """Generator som lyssnar live på realtidshändelser (SSE) från Grundbok."""
        url = f"{self.base_url}/api/v1/companies/{self.company_id}/events"
        req = urllib.request.Request(
            url,
            headers={
                "Authorization": f"Bearer {self.token}",
                "Accept": "text/event-stream",
            },
        )
        with urllib.request.urlopen(req, timeout=None) as resp:
            for raw_line in resp:
                line = raw_line.decode("utf-8", errors="replace").strip()
                if line.startswith("data:"):
                    yield json.loads(line[5:].strip())
