// Drives org_kde_kwin_fake_input in the NESTED kwin (scripts/kwin-nested/nest.sh) only: pointer and keys.
// Reads lines from stdin:
//   move X Y | rel DX DY | down BTN | up BTN | click BTN | key CODE STATE | tap CODE | axis A V | sleep MS
// BTN: 272 left, 273 right, 274 middle. CODE: linux evdev keycode.
//
// Usage: printf 'move 400 300\nclick 272\n' | scripts/kwin-nested/in.sh <root>/fakein
//   (in.sh sets KWIN_NEST=1 and the nested WAYLAND_DISPLAY; run bare, it refuses.) KWin lets only the
//   binary named in the session's nested-fakein.desktop (nest.sh: <root>/fakein, or KWIN_NEST_FAKEIN) use
//   the protocol, so build it to that path first.
//
// Build. Install (Fedora): gcc, wayland-devel (pkg-config wayland-client), wayland-scanner (in
// wayland-devel) and plasma-wayland-protocols-devel, which provides the protocol file
// /usr/share/plasma-wayland-protocols/fake-input.xml (plasma's, LGPL-2.1-or-later; nothing of it is kept here):
//   P=/usr/share/plasma-wayland-protocols; B=<root>/build; mkdir -p $B
//   wayland-scanner client-header $P/fake-input.xml $B/fake-input-client.h
//   wayland-scanner private-code  $P/fake-input.xml $B/fake-input.c
//   gcc -I$B -o <root>/fakein scripts/kwin-nested/fakein.c $B/fake-input.c $(pkg-config --cflags --libs wayland-client)
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <wayland-client.h>
#include "fake-input-client.h"

static struct org_kde_kwin_fake_input *fi;
static void reg_global(void *d, struct wl_registry *r, uint32_t name, const char *iface, uint32_t ver) {
    if (strcmp(iface, "org_kde_kwin_fake_input") == 0)
        fi = wl_registry_bind(r, name, &org_kde_kwin_fake_input_interface, ver < 4 ? ver : 4);
}
static void reg_remove(void *d, struct wl_registry *r, uint32_t n) {}
static const struct wl_registry_listener rl = {reg_global, reg_remove};

int main(void) {
    if (!getenv("KWIN_NEST")) { fprintf(stderr, "refused: not started through scripts/kwin-nested/in.sh (KWIN_NEST unset): this must never reach the desktop session\n"); return 2; }
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) { perror("connect"); return 1; }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &rl, NULL);
    wl_display_roundtrip(dpy);
    if (!fi) { fprintf(stderr, "no fake input\n"); return 1; }
    org_kde_kwin_fake_input_authenticate(fi, "audit", "audit");
    wl_display_roundtrip(dpy);
    char line[256];
    while (fgets(line, sizeof line, stdin)) {
        double a, b; unsigned u, v;
        if (sscanf(line, "move %lf %lf", &a, &b) == 2)
            org_kde_kwin_fake_input_pointer_motion_absolute(fi, wl_fixed_from_double(a), wl_fixed_from_double(b));
        else if (sscanf(line, "rel %lf %lf", &a, &b) == 2)
            org_kde_kwin_fake_input_pointer_motion(fi, wl_fixed_from_double(a), wl_fixed_from_double(b));
        else if (sscanf(line, "down %u", &u) == 1) org_kde_kwin_fake_input_button(fi, u, 1);
        else if (sscanf(line, "up %u", &u) == 1) org_kde_kwin_fake_input_button(fi, u, 0);
        else if (sscanf(line, "click %u", &u) == 1) { org_kde_kwin_fake_input_button(fi, u, 1); wl_display_roundtrip(dpy); usleep(30000); org_kde_kwin_fake_input_button(fi, u, 0); }
        else if (sscanf(line, "key %u %u", &u, &v) == 2) org_kde_kwin_fake_input_keyboard_key(fi, u, v);
        else if (sscanf(line, "tap %u", &u) == 1) { org_kde_kwin_fake_input_keyboard_key(fi, u, 1); wl_display_roundtrip(dpy); usleep(20000); org_kde_kwin_fake_input_keyboard_key(fi, u, 0); }
        else if (sscanf(line, "axis %u %lf", &u, &a) == 2) org_kde_kwin_fake_input_axis(fi, u, wl_fixed_from_double(a));
        else if (sscanf(line, "sleep %u", &u) == 1) { wl_display_roundtrip(dpy); usleep(u * 1000); }
        wl_display_roundtrip(dpy);
    }
    wl_display_roundtrip(dpy);
    return 0;
}
