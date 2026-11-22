def page(items, number, size):
    """Return page `number` (1-based) of `items`, `size` items per page."""
    start = number * size
    return items[start:start + size]


def page_count(items, size):
    """How many pages `items` fill, `size` items per page."""
    return len(items) // size
