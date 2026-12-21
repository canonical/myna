// Stand-in com.canonical.Myna.Dictation: publishes what STATE_FILE says.
// {"shown":bool,"announce":bool,"captions":[...],"draft":[text,tail]}
imports.gi.versions.Gio = '2.0';
const {Gio, GLib} = imports.gi;

const XML = `<node><interface name="com.canonical.Myna.Dictation">
<method name="RegisterClient"><arg type="u" direction="out"/></method>
<method name="UnregisterClient"><arg type="u" direction="out"/></method>
<method name="Escape"/>
<method name="SetCaptionsShown"><arg type="b" direction="in"/></method>
<property name="State" type="s" access="read"/>
<property name="StatusMessage" type="s" access="read"/>
<property name="AudioRms" type="d" access="read"/>
<property name="AudioPeak" type="d" access="read"/>
<property name="HudStyle" type="s" access="read"/>
<property name="Announcement" type="s" access="read"/>
<property name="DraftText" type="s" access="read"/>
<property name="DraftTail" type="s" access="read"/>
<property name="Captions" type="s" access="read"/>
<property name="CaptionsShown" type="b" access="read"/>
<property name="CaptionsAnnounce" type="b" access="read"/>
</interface></node>`;

const stateFile = ARGV[0];
const values = {State: 's:idle', StatusMessage: 's:', AudioRms: 'd:0', AudioPeak: 'd:0',
    HudStyle: 's:bar', Announcement: 's:', DraftText: 's:', DraftTail: 's:', Captions: 's:',
    CaptionsShown: 'b:0', CaptionsAnnounce: 'b:0'};
const cur = {};
let impl;
const loop = new GLib.MainLoop(null, false);
const info = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0];

function variant(spec) {
    const [t, v] = [spec[0], spec.slice(2)];
    return t === 'b' ? GLib.Variant.new_boolean(v === '1') : t === 'd' ? GLib.Variant.new_double(Number(v)) : GLib.Variant.new_string(v);
}

Gio.bus_own_name(Gio.BusType.SESSION, 'com.canonical.Myna.Dictation', Gio.BusNameOwnerFlags.NONE,
    conn => {
        impl = conn.register_object('/com/canonical/Myna/Dictation', info,
            (c, s, p, i, method, params, inv) => {
                if (method === 'SetCaptionsShown') {
                    GLib.file_set_contents(stateFile + '.called', `SetCaptionsShown(${params.deep_unpack()[0]})\n`);
                    if (!params.deep_unpack()[0]) {
                        const st = JSON.parse(new TextDecoder().decode(GLib.file_get_contents(stateFile)[1]));
                        st.shown = false;
                        GLib.file_set_contents(stateFile, JSON.stringify(st));
                    }
                    inv.return_value(null);
                } else {
                    inv.return_value(method === 'Escape' ? null : GLib.Variant.new('(u)', [1]));
                }
            },
            (c, s, p, i, prop) => variant(values[prop]), null);
        GLib.timeout_add(GLib.PRIORITY_DEFAULT, 100, () => {
            let st;
            try {
                st = JSON.parse(new TextDecoder().decode(GLib.file_get_contents(stateFile)[1]));
            } catch { return GLib.SOURCE_CONTINUE; }
            const want = {
                Captions: `s:${JSON.stringify({captions: st.captions ?? []})}`,
                CaptionsShown: `b:${st.shown ? 1 : 0}`,
                CaptionsLook: `s:${JSON.stringify(st.look ?? {})}`,
                CaptionsAnnounce: `b:${st.announce ? 1 : 0}`,
                DraftText: `s:${st.draft?.[0] ?? ''}`,
                DraftTail: `s:${st.draft?.[1] ?? ''}`,
            };
            const changed = {};
            for (const [k, v] of Object.entries(want)) {
                if (cur[k] !== v) {
                    cur[k] = v;
                    values[k] = v;
                    changed[k] = variant(v);
                }
            }
            if (Object.keys(changed).length) {
                conn.emit_signal(null, '/com/canonical/Myna/Dictation', 'org.freedesktop.DBus.Properties',
                    'PropertiesChanged', new GLib.Variant('(sa{sv}as)',
                        ['com.canonical.Myna.Dictation', changed, []]));
            }
            return GLib.SOURCE_CONTINUE;
        });
    }, null, null);
loop.run();
