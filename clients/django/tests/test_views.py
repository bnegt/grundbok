import copy
import urllib.error
from types import SimpleNamespace
from unittest.mock import patch

from django.conf import settings
from django.core.checks import run_checks
from django.core.exceptions import ImproperlyConfigured
from django.test import SimpleTestCase, override_settings
from grundbok_client import GrundbokClient, GrundbokError

from grundbok_django.conf import Access
from grundbok_django.templatetags.grundbok import kr

API = "/api/v1/companies/7"
YEARS = [
    {"id": 1002, "start": "2025-07-01", "slut": "2026-06-30", "stangt": False},
    {"id": 1001, "start": "2024-01-01", "slut": "2024-12-31", "stangt": True},
]
INCOME = {
    "intakter": [{"konto": 3001, "namn": "Försäljning <b>", "ore": 123456789}],
    "kostnader": [{"konto": 5410, "namn": "Inventarier", "ore": 5}],
    "summa_intakter": 123456789, "summa_kostnader": 5, "resultat": 123456784,
}
BALANCE = {
    "tillgangar": [{"konto": 1930, "namn": "Bank", "ore": 15000}],
    "eget_kapital_och_skulder": [{"konto": 2010, "namn": "Eget kapital", "ore": 10000}],
    "summa_tillgangar": 15000, "summa_ek_skulder": 10000, "beraknat_resultat": 5000,
}
LEDGER = [{"konto": 1930, "namn": "Bank", "ingaende": 100, "utgaende": -150, "poster": [
    {"verifikation_id": 1, "nr": "2025/26-A1", "datum": "2025-08-01", "text": "Köp", "motpart": "Butiken", "ore": -250, "saldo": -150}]}]


def access(request):
    return Access(company_id=7)


def denied(request):
    return None


def denied_anonymous(request):
    request.user = SimpleNamespace(is_authenticated=False)


def denied_member(request):
    request.user = SimpleNamespace(is_authenticated=True)


def config(**extra):
    return override_settings(GRUNDBOK={**settings.GRUNDBOK, **extra})


class Views(SimpleTestCase):
    def setUp(self):
        self.answers = copy.deepcopy({
            "/fiscal-years": YEARS,
            "/reports/income-statement": INCOME,
            "/reports/balance-sheet": BALANCE,
            "/reports/general-ledger": LEDGER,
        })
        self.calls = []

        def request(client, method, path, *args, **kwargs):
            self.calls.append((method, path))
            answer = self.answers[path.removeprefix(API).split("?")[0]]
            if isinstance(answer, Exception):
                raise answer
            return answer

        p = patch.object(GrundbokClient, "_request", request)
        p.start()
        self.addCleanup(p.stop)

    def test_income_statement_shows_latest_year(self):
        r = self.client.get("/bok/")
        self.assertContains(r, "1\u00a0234\u00a0567,84 kr")
        self.assertContains(r, "Försäljning &lt;b&gt;")
        self.assertContains(r, "2025/26")
        self.assertContains(r, "?year=1002&amp;account=3001")
        self.assertIn("no-store", r["Cache-Control"])
        self.assertEqual(self.calls, [("GET", f"{API}/fiscal-years"), ("GET", f"{API}/reports/income-statement?ar_id=1002")])

    def test_open_year_adds_the_result(self):
        r = self.client.get("/bok/balance-sheet/")
        self.assertEqual((r.context["total_equity_liabilities"], r.context["difference"]), (15000, 0))
        self.assertContains(r, "Årets resultat")
        self.assertNotContains(r, "går inte ihop")

    def test_closed_year_does_not_count_the_result_twice(self):
        self.answers["/reports/balance-sheet"]["summa_ek_skulder"] = 15000
        r = self.client.get("/bok/balance-sheet/?year=1001")
        self.assertEqual((r.context["total_equity_liabilities"], r.context["difference"]), (15000, 0))
        self.assertNotContains(r, "Årets resultat")

    def test_unbalanced_sheet_is_shown_as_an_error(self):
        self.answers["/reports/balance-sheet"]["summa_tillgangar"] = 15001
        self.assertContains(self.client.get("/bok/balance-sheet/"), "Skillnaden är 0,01 kr")

    def test_general_ledger_for_one_account(self):
        r = self.client.get("/bok/general-ledger/?year=1001&account=1930")
        self.assertContains(r, "2025/26-A1")
        self.assertContains(r, "-1,50")
        self.assertEqual(self.calls[-1][1], f"{API}/reports/general-ledger?ar_id=1001&konto=1930")

    def test_other_years_and_bad_numbers_give_404(self):
        for q in ("year=99", "year=x", "year=-1", "year=²", "account=99999", "account=1930%26ar_id%3D5"):
            self.assertEqual(self.client.get(f"/bok/general-ledger/?{q}").status_code, 404, q)
        self.assertFalse([c for c in self.calls if "/reports/" in c[1]])

    def test_no_years_yet(self):
        self.answers["/fiscal-years"] = []
        for page in ("income-statement", "balance-sheet", "general-ledger"):
            self.assertContains(self.client.get(f"/bok/{page}/"), "Inget är bokfört än")

    def test_errors_give_a_page_without_details(self):
        for error in (GrundbokError(401, "fel hemlig-token"), urllib.error.URLError("nekad"), TimeoutError(), ValueError()):
            self.answers["/fiscal-years"] = error
            with self.assertLogs("grundbok_django", "ERROR"):
                r = self.client.get("/bok/")
            self.assertContains(r, "går inte att läsa just nu", status_code=502)
            self.assertNotContains(r, "hemlig-token", status_code=502)

    def test_access_is_denied_before_grundbok_is_asked(self):
        for name in (None, "tests.test_views.denied", "tests.test_views.denied_member"):
            with config(ACCESS=name):
                self.assertEqual(self.client.get("/bok/").status_code, 403, name)
        with config(ACCESS="tests.test_views.denied_anonymous"):
            r = self.client.get("/bok/balance-sheet/?year=1001")
            self.assertEqual(r.status_code, 302)
            self.assertIn("next=/bok/balance-sheet/%3Fyear%3D1001", r["Location"])
        self.assertEqual(self.calls, [])

    def test_wrong_kind_of_access_is_an_error(self):
        with config(ACCESS=lambda request: 7), self.assertRaises(ImproperlyConfigured):
            self.client.get("/bok/")

    def test_pages_only_read(self):
        self.assertEqual(self.client.post("/bok/").status_code, 405)

    def test_project_can_replace_a_template(self):
        templates = copy.deepcopy(settings.TEMPLATES)
        templates[0]["DIRS"] = ["tests/templates"]
        with override_settings(TEMPLATES=templates):
            self.assertContains(self.client.get("/bok/"), "mitt-projekt")


class Helpers(SimpleTestCase):
    def test_kr(self):
        for ore, text in ((0, "0,00"), (5, "0,05"), (-5, "-0,05"), (-123456, "-1\u00a0234,56")):
            self.assertEqual(kr(ore), text)

    def test_checks_name_what_is_missing(self):
        with override_settings(GRUNDBOK={}):
            self.assertEqual({e.id for e in run_checks()}, {"grundbok.E001", "grundbok.E002", "grundbok.E003"})
