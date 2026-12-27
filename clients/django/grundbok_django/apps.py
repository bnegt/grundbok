from django.apps import AppConfig


class GrundbokConfig(AppConfig):
    name = "grundbok_django"
    label = "grundbok"
    verbose_name = "Grundbok"

    def ready(self):
        from . import checks  # noqa: F401
