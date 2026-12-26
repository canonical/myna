/* Lists the Wayland globals the compositor offers this client, one per line.
 * The Flatpak lab probes run it natively and in a sandbox, to see whether the
 * layer-shell the HUD needs survives the sandbox (a security-context
 * compositor may hide it). Built in the noble container: gcc wl-globals.c
 * -lwayland-client -o wl-globals. */
#include <stdio.h>
#include <wayland-client.h>

static void global(void *data, struct wl_registry *r, uint32_t name,
                   const char *iface, uint32_t version)
{
    (void)data; (void)r; (void)name;
    printf("%s %u\n", iface, version);
}

static void global_remove(void *data, struct wl_registry *r, uint32_t name)
{
    (void)data; (void)r; (void)name;
}

static const struct wl_registry_listener listener = { global, global_remove };

int main(void)
{
    struct wl_display *display = wl_display_connect(NULL);
    if (!display) {
        fputs("cannot connect to the Wayland display\n", stderr);
        return 1;
    }
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &listener, NULL);
    wl_display_roundtrip(display);
    return 0;
}
