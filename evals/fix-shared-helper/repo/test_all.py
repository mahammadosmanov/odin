from cart import total_cents
from invoice import line

assert total_cents(["1.50", "2.05"]) == 355
assert total_cents(["3"]) == 300
assert line("tea", "0.5") == "tea: 50 cents"
print("ok")
