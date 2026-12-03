format = "UDZO"
files = [defines["app"]]
symlinks = {"Applications": "/Applications"}
background = defines["background"]

# Finder counts the title bar in the window height, but not in icon coordinates.
window_rect = ((160, 140), (560, 312))
icon_size = 96
text_size = 14
icon_locations = {"Meridian.app": (158, 171), "Applications": (402, 171)}
