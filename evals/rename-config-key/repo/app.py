from loader import load

host, timeout = load()
assert isinstance(timeout, int)
print(f"connecting to {host} with timeout {timeout}s")
