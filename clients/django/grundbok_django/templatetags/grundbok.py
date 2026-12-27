from django import template

register = template.Library()


@register.filter
def kr(ore):
    """Ören som kronor: 1234550 blir "12 345,50" med hårda mellanslag."""
    ore = int(ore)
    kronor, rest = divmod(abs(ore), 100)
    return f"{'-' if ore < 0 else ''}{kronor:,}".replace(",", "\u00a0") + f",{rest:02d}"
