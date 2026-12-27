from django.conf import settings
from django.core.checks import Error, register


@register()
def check_settings(app_configs, **kwargs):
    config = getattr(settings, "GRUNDBOK", {})
    return [
        Error(f"GRUNDBOK['{key}'] saknas i inställningarna", hint="Se README för grundbok-django.", id=f"grundbok.E00{n}")
        for n, key in enumerate(("URL", "TOKEN", "ACCESS"), 1)
        if not config.get(key)
    ]
