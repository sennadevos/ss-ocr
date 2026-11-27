"""Runs inside the container: image path in, Mirage's JSON record out."""
import json
import sys

import cactus

result = cactus.Mirage().describe(sys.argv[1])
json.dump(result, sys.stdout, default=str)
