#!/bin/sh
# Prints the number of non-empty lines in the file given as $1.
grep -c '' "$1"
