import sys


def main(argv):
    path = argv[1]
    with open(path) as f:
        text = f.read()
    print(len(text.split()))


if __name__ == "__main__":
    main(sys.argv)
