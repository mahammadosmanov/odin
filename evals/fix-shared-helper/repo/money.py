def to_cents(amount):
    """Convert a decimal string like "12.30" to integer cents."""
    whole, _, frac = amount.partition(".")
    return int(whole) * 100 + int(frac or 0)
