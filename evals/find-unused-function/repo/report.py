from shapes import area, is_square, perimeter


def describe(width, height):
    kind = "square" if is_square(width, height) else "rectangle"
    return f"{kind}: area {area(width, height)}, perimeter {perimeter(width, height)}"
