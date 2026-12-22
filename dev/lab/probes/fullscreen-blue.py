"""A fullscreen window painted solid blue, for the Xorg unredirect probe."""

import gi


def main() -> None:
    gi.require_version("Gtk", "3.0")
    gi.require_version("Gdk", "3.0")
    from gi.repository import Gdk, Gtk

    css = Gtk.CssProvider()
    css.load_from_data(b"window, window * { background: #0000ff; }")
    Gtk.StyleContext.add_provider_for_screen(
        Gdk.Screen.get_default(), css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
    )
    win = Gtk.Window(title="blue")
    win.connect("destroy", Gtk.main_quit)
    win.fullscreen()
    win.show_all()
    Gtk.main()


main()
