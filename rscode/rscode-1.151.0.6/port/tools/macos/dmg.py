"""Finder layout for dmgbuild. All positions are in points."""

import os

app = os.path.abspath(defines["app"])
files = [app]
symlinks = {"Applications": "/Applications"}
# The picture of KnoxCoder 2.x's disk image, 480 x 320, from the repository around this tree.
background = os.path.abspath(os.path.join(os.environ.get("KNOXCODER_SRC", "../.."), "build/darwin/dmg-background-stable.tiff"))
# Finder includes the 32-point title bar in the saved window frame.
window_rect = ((160, 140), (480, 320 + 32))
icon_size = 80
text_size = 12
icon_locations = {os.path.basename(app): (120, 160), "Applications": (360, 160)}
