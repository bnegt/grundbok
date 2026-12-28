# grundbok-django

Django-app som visar bokföringen i [Grundbok](../../README.md). Den här versionen läser bara: verifikationer med underlag, resultaträkning, balansräkning och huvudbok.

Appen har inga egna tabeller och inga bokföringsregler. Allt hämtas från Grundboks API när sidan öppnas.

## Installera

```bash
pip install "grundbok-django @ git+https://github.com/bnegt/grundbok.git#subdirectory=clients/django"
```

Python-klienten följer med. Appen behöver också `django.contrib.auth` och `django.contrib.staticfiles`. Lägg sedan till den:

```python
# settings.py
INSTALLED_APPS = [..., "grundbok_django"]

GRUNDBOK = {
    "URL": "http://127.0.0.1:8100",
    "TOKEN": os.environ["GRUNDBOK_TOKEN"],  # aldrig i koden
    "ACCESS": "mittprojekt.bokforing.access",
    "TIMEOUT": 15,  # sekunder, valfritt
}

# urls.py
path("bokforing/", include("grundbok_django.urls")),
```

## Vem får se vad?

Det bestämmer ditt projekt. `ACCESS` är en funktion som får `request` och ger tillbaka företagets id i Grundbok, eller `None` för att neka:

```python
from grundbok_django.conf import Access

def access(request):
    if request.user.has_perm("mittprojekt.las_bokforing"):
        return Access(company_id=1)
    return None
```

Utan `ACCESS` nekas allt. Den som inte är inloggad skickas till inloggningen, övriga får 403.

Tjänstetoken når alla företag i Grundbok. Hämta därför aldrig `company_id` direkt från adressen eller ett formulär utan att kontrollera det.

## Egen design

Lägg en mall med samma namn i ditt projekts mallmapp (`DIRS`), eller i en app som står före `grundbok_django`. Oftast räcker `grundbok/base.html`:

```django
{% extends "min_bas.html" %}
{% block innehall %}{% block content %}{% endblock %}{% endblock %}
```

| Mall | Innehåll |
|---|---|
| `grundbok/base.html` | Ramen runt alla sidor, med blocket `content` |
| `grundbok/_header.html` | Rubrik, länkar och val av räkenskapsår |
| `grundbok/_rows.html` | En tabell med konton |
| `grundbok/income_statement.html` | `report` |
| `grundbok/balance_sheet.html` | `report`, `result`, `total_equity_liabilities`, `difference` |
| `grundbok/general_ledger.html` | `accounts`, `account` |
| `grundbok/voucher_list.html` | `vouchers`, `query`, `page_number`, `previous_page`, `next_page` |
| `grundbok/voucher_detail.html` | `voucher`, `rows` med `debit` och `credit`. Får inte `years` och `year` |
| `grundbok/unavailable.html` | Visas när Grundbok inte svarar |

Alla sidor får `title` och `page`, och sidorna för ett räkenskapsår även `years` och `year`. Belopp är heltal i ören, skriv dem med `{% load grundbok %}{{ belopp|kr }}`.

## Testa

```bash
cd clients/django
PYTHONPATH=.:../python python -m django test --settings=tests.settings
```
