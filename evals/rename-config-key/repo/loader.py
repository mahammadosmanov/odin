import json


def load(path="config.json"):
    with open(path) as f:
        config = json.load(f)
    return config["host"], config["timeout"]
