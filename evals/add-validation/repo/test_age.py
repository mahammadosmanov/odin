from age import parse_age

assert parse_age("42") == 42
assert parse_age(" 7 ") == 7
for bad in ["", "abc", "-1", "151", "4.5"]:
    try:
        parse_age(bad)
    except ValueError:
        continue
    raise AssertionError(f"accepted {bad!r}")
print("ok")
