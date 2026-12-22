"""A fullscreen, opaque window of one colour on a 24-bit visual: what a video
is to the compositor. GTK 4 windows carry an alpha channel, which keeps Mutter
from unredirecting them, so this is GTK 3."""

import gi


def main() -> None:
    gi.require_version("Gtk", "3.0")
    gi.require_version("Gdk", "3.0")
    from gi.repository import Gdk, Gtk

    css = Gtk.CssProvider()
    css.load_from_data(b"window { background: #ff00ff; }")
    Gtk.StyleContext.add_provider_for_screen(
        Gdk.Screen.get_default(), css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
    )
    win = Gtk.Window()
    win.fullscreen()
    win.connect("destroy", Gtk.main_quit)
    win.show_all()
    Gtk.main()


main()
