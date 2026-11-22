from money import to_cents


def total_cents(prices):
    return sum(to_cents(price) for price in prices)
