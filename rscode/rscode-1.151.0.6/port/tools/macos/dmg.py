"""Finder layout for dmgbuild. All positions are in points."""

import os

app = os.path.abspath(defines["app"])
files = [app]
symlinks = {"Applications": "/Applications"}
background = os.path.abspath("port/assets/dmg.png")
# Finder includes the 32-point title bar in the saved window frame.
window_rect = ((160, 140), (817, 522 + 32))
icon_size = 128
text_size = 14
icon_locations = {os.path.basename(app): (207, 272), "Applications": (610, 272)}
