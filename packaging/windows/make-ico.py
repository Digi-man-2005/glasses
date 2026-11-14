#!/usr/bin/env python3
"""Build glasses.ico (a 256x256 PNG inside an ICO container) from the shared icon drawing. Usage: make-ico.py out.ico"""
import os, struct, subprocess, sys, tempfile

here = os.path.dirname(os.path.abspath(__file__))
with tempfile.TemporaryDirectory() as t:
    png = os.path.join(t, "i.png")
    subprocess.check_call([sys.executable, os.path.join(here, "..", "macos", "make-icon.py"), png, "256"])
    data = open(png, "rb").read()
header = struct.pack("<HHH", 0, 1, 1)
entry = struct.pack("<BBBBHHII", 0, 0, 0, 0, 1, 32, len(data), 6 + 16)  # 0 = 256 px
open(sys.argv[1], "wb").write(header + entry + data)
