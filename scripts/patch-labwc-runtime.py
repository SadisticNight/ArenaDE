#!/usr/bin/env python3
"""Apply the small identity bridge to the pinned labwc tree; fail on drift."""
from pathlib import Path
import shutil
import sys


def patch(source, root):
    source = Path(source)
    xml = 'arenade-toplevel-identity-v1.xml'
    shutil.copy2(Path(root) / 'dist/labwc' / xml, source / 'protocols' / xml)
    additions = {
        'protocols/meson.build': (
            "server_protocols = [",
            "server_protocols = [\n\t'arenade-toplevel-identity-v1.xml',"),
        'include/foreign-toplevel/foreign.h': (
            'struct view;',
            'struct view;\nstruct wl_display;\nvoid arenade_toplevel_identity_init(struct wl_display *display);'),
        'src/server.c': (
            '#include "idle.h"',
            '#include "idle.h"\n#include "foreign-toplevel/foreign.h"'),
    }
    for filename, (old, new) in additions.items():
        p = source / filename
        text = p.read_text()
        if text.count(old) != 1:
            raise ValueError(f'{filename}: expected exactly one patch anchor')
        p.write_text(text.replace(old, new))
    p = source / 'src/server.c'
    text = p.read_text()
    anchor = '\twlr_screencopy_manager_v1_create(server.wl_display);'
    if text.count(anchor) != 1:
        raise ValueError('server.c: capture initialization anchor changed')
    p.write_text(text.replace(anchor, anchor + '\n\tarenade_toplevel_identity_init(server.wl_display);'))
    p = source / 'src/main.c'
    text = p.read_text()
    anchor = '\tbindtextdomain(GETTEXT_PACKAGE, LOCALEDIR);'
    if text.count(anchor) != 1:
        raise ValueError('main.c: locale initialization anchor changed')
    p.write_text(text.replace(anchor, '\tconst char *arena_locale = getenv("ARENADE_LABWC_LOCALEDIR");\n'
                             '\tbindtextdomain(GETTEXT_PACKAGE, arena_locale ? arena_locale : LOCALEDIR);'))
    p = source / 'src/foreign-toplevel/foreign.c'
    text = p.read_text()
    text += r'''

/* ArenaDE's private bridge only returns an already-public ext identifier.
 * Compare actual resources owned by this client, never resource user-data from
 * arbitrary objects. A closed/invalid object resolves to the empty string. */
#include <wlr/types/wlr_ext_foreign_toplevel_list_v1.h>
#include <wlr/types/wlr_foreign_toplevel_management_v1.h>
#include "arenade-toplevel-identity-v1-protocol.h"
#include "labwc.h"

static void
identity_destroy(struct wl_client *client, struct wl_resource *resource)
{
    wl_resource_destroy(resource);
}

static void
identity_identify(struct wl_client *client, struct wl_resource *resource,
        uint32_t object_id, uint32_t cookie)
{
    struct wl_resource *requested = wl_client_get_object(client, object_id);
    const char *identifier = "";
    struct view *view;
    wl_list_for_each(view, &server.views, link) {
        struct foreign_toplevel *toplevel = view->foreign_toplevel;
        if (!requested || !toplevel || !toplevel->wlr_toplevel.handle
                || !toplevel->ext_toplevel.handle) {
            continue;
        }
        struct wl_resource *candidate;
        wl_resource_for_each(candidate, &toplevel->wlr_toplevel.handle->resources) {
            if (candidate == requested && wl_resource_get_client(candidate) == client) {
                identifier = toplevel->ext_toplevel.handle->identifier;
                goto found;
            }
        }
    }
found:
    arenade_toplevel_identity_manager_v1_send_identifier(resource, cookie, identifier);
}

static const struct arenade_toplevel_identity_manager_v1_interface identity_impl = {
    .destroy = identity_destroy,
    .identify = identity_identify,
};

static void
identity_bind(struct wl_client *client, void *data, uint32_t version, uint32_t id)
{
    struct wl_resource *resource = wl_resource_create(client,
        &arenade_toplevel_identity_manager_v1_interface, 1, id);
    if (!resource) {
        wl_client_post_no_memory(client);
        return;
    }
    wl_resource_set_implementation(resource, &identity_impl, NULL, NULL);
}

void
arenade_toplevel_identity_init(struct wl_display *display)
{
    if (!wl_global_create(display, &arenade_toplevel_identity_manager_v1_interface,
            1, NULL, identity_bind)) {
        wlr_log(WLR_ERROR, "ArenaDE: cannot register toplevel identity bridge");
    }
}
'''
    p.write_text(text)


if __name__ == '__main__':
    patch(sys.argv[1], Path(__file__).resolve().parents[1])
