def subtotal(items):
    """Cents: sum of price_cents * quantity over (price_cents, quantity) pairs."""
    return sum(price * quantity for price, quantity in items)
