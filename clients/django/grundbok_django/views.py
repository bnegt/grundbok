"""Sidor som bara läser. Varje sida frågar först projektet om behörighet och hämtar sedan från Grundbok."""

from __future__ import annotations

import logging

from django.contrib.auth.views import redirect_to_login
from django.core.exceptions import PermissionDenied
from django.http import Http404
from django.shortcuts import render
from django.utils.decorators import method_decorator
from django.views import View
from django.views.decorators.cache import never_cache
from grundbok_client import GrundbokError

from .conf import get_access, get_client

log = logging.getLogger(__name__)


def year_label(year: dict) -> str:
    """Samma etikett som i Grundbok: "2026", eller "2025/26" för ett brutet år."""
    start, end = year["start"][:4], year["slut"][:4]
    return start if start == end else f"{start}/{end[2:]}"


def number_param(request, name: str) -> int | None:
    value = request.GET.get(name)
    if not value:
        return None
    if not (value.isascii() and value.isdigit() and len(value) < 19):
        raise Http404(f"Ogiltigt värde för {name}")
    return int(value)


@method_decorator(never_cache, name="dispatch")
class ReportView(View):
    http_method_names = ["get", "head", "options"]
    template_name = ""
    title = ""

    def fetch(self, client, year: dict) -> dict:
        """Hämtar rapporten och ger det som mallen behöver."""
        raise NotImplementedError

    def get(self, request):
        access = get_access(request)
        if access is None:
            user = getattr(request, "user", None)
            if user is not None and not user.is_authenticated:
                return redirect_to_login(request.get_full_path())
            raise PermissionDenied

        context = {"title": self.title, "page": request.resolver_match.url_name}
        wanted = number_param(request, "year")
        client = get_client(access)
        try:
            years = [{**y, "label": year_label(y)} for y in client.fiscal_years()]
            if wanted is None:
                year = years[0] if years else None
            else:
                year = next((y for y in years if y["id"] == wanted), None)
                if year is None:
                    raise Http404("Räkenskapsåret finns inte")
            context |= {"years": years, "year": year}
            if year:
                context |= self.fetch(client, year)
        except GrundbokError as e:
            # Meddelandet kan handla om token eller databas. Det hör hemma i loggen, inte på sidan.
            log.error("Grundbok svarade %s på %s: %s", e.status, request.path, e.message)
            return self.failed(request, context)
        except (OSError, ValueError) as e:
            log.error("Grundbok gick inte att läsa för %s: %s", request.path, e)
            return self.failed(request, context)
        return render(request, self.template_name, context)

    def failed(self, request, context):
        return render(request, "grundbok/unavailable.html", context, status=502)


class IncomeStatement(ReportView):
    template_name = "grundbok/income_statement.html"
    title = "Resultaträkning"

    def fetch(self, client, year):
        return {"report": client.income_statement(year["id"])}


class BalanceSheet(ReportView):
    template_name = "grundbok/balance_sheet.html"
    title = "Balansräkning"

    def fetch(self, client, year):
        report = client.balance_sheet(year["id"])
        # Årets resultat hamnar på ett eget konto först när året avslutas. Till dess visas det på en egen rad.
        result = None if year["stangt"] else report["beraknat_resultat"]
        total = report["summa_ek_skulder"] + (result or 0)
        return {
            "report": report,
            "result": result,
            "total_equity_liabilities": total,
            "difference": report["summa_tillgangar"] - total,
        }


class GeneralLedger(ReportView):
    template_name = "grundbok/general_ledger.html"
    title = "Huvudbok"

    def fetch(self, client, year):
        account = number_param(self.request, "account")
        if account is not None and account > 9999:
            raise Http404("Kontot finns inte")
        return {"accounts": client.general_ledger(year["id"], account), "account": account}
