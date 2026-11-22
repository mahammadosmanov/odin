from money import to_cents


def line(name, price):
    return f"{name}: {to_cents(price)} cents"
