"""Inställningarna i `settings.GRUNDBOK` och vem som får se vad."""

from __future__ import annotations

from dataclasses import dataclass

from django.conf import settings
from django.core.exceptions import ImproperlyConfigured
from django.utils.module_loading import import_string
from grundbok_client import GrundbokClient

DEFAULT_TIMEOUT = 15.0


@dataclass(frozen=True)
class Access:
    """Det som projektets funktion `ACCESS` ger tillbaka: företaget i Grundbok som användaren får läsa."""

    company_id: int


def _settings() -> dict:
    return getattr(settings, "GRUNDBOK", {})


def get_access(request) -> Access | None:
    """Frågar projektet. Utan `ACCESS`, eller om funktionen ger `None`, nekas allt."""
    path = _settings().get("ACCESS")
    if not path:
        return None
    access = (import_string(path) if isinstance(path, str) else path)(request)
    if access is not None and not isinstance(access, Access):
        raise ImproperlyConfigured("GRUNDBOK['ACCESS'] ska ge tillbaka Access eller None")
    return access


def get_client(access: Access) -> GrundbokClient:
    config = _settings()
    try:
        url, token = config["URL"], config["TOKEN"]
    except KeyError as e:
        raise ImproperlyConfigured(f"GRUNDBOK[{e}] saknas i inställningarna") from None
    return GrundbokClient(url, token, access.company_id, timeout=config.get("TIMEOUT", DEFAULT_TIMEOUT))
