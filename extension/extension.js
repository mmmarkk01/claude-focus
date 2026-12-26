import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {QuickMenuToggle, SystemIndicator} from 'resource:///org/gnome/shell/ui/quickSettings.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Cli from './cli.js';
import {Highlights} from './highlight.js';
import {WaitingMenu} from './waitingMenu.js';
import {isKnownTerminal, resolveWindow} from './windowMatch.js';

// Trust model: everything on the session bus is trusted as the logged-in user.
// The bus only admits that user's processes, and those can already do far worse
// than raise a window, so callers aren't authenticated (the real one is a
// short-lived `claude-focus`, with nothing about it to verify). What we do limit
// is what a call can reach: by PID, only windows of known terminals and of the
// user's `extra_terminals`; by marker, only windows titled with a full
// `[cf:<id8>]` tag. See README "Security".
const IFACE_XML = `
<node>
  <interface name="org.gnome.Shell.Extensions.FocusByPid">
    <method name="ActivateByPid">
      <arg type="u" direction="in" name="pid"/>
      <arg type="b" direction="out" name="success"/>
    </method>
    <method name="HighlightByPid">
      <arg type="u" direction="in" name="pid"/>
      <arg type="u" direction="in" name="duration_ms"/>
      <arg type="b" direction="out" name="success"/>
    </method>
    <method name="RaiseSession">
      <arg type="s" direction="in" name="marker"/>
      <arg type="u" direction="in" name="pid"/>
      <arg type="u" direction="in" name="duration_ms"/>
      <arg type="y" direction="in" name="border_width"/>
      <arg type="u" direction="in" name="border_color"/>
      <arg type="b" direction="out" name="found"/>
      <arg type="b" direction="out" name="already_focused"/>
    </method>
    <method name="HighlightBySession">
      <arg type="s" direction="in" name="marker"/>
      <arg type="u" direction="in" name="pid"/>
      <arg type="u" direction="in" name="duration_ms"/>
      <arg type="b" direction="out" name="found"/>
      <arg type="b" direction="out" name="already_focused"/>
    </method>
    <method name="IsSessionFocused">
      <arg type="s" direction="in" name="marker"/>
      <arg type="b" direction="out" name="focused"/>
    </method>
    <method name="ExtensionVersion">
      <arg type="u" direction="out" name="version"/>
    </method>
  </interface>
</node>`;

// The Quick Settings tile: click = on/off, chevron = mode, sound, test, settings.
const FocusToggle = GObject.registerClass(
class FocusToggle extends QuickMenuToggle {
    _init(ext) {
        super._init({title: 'Claude Focus', subtitle: '', gicon: ext.focusIcon, toggleMode: true});
        this._ext = ext;
        this._syncing = false;

        this.menu.setHeader(ext.focusIcon, 'Claude Focus');

        this._modeItems = new Map();
        for (const [id, label] of Cli.MODES) {
            const item = new PopupMenu.PopupMenuItem(label);
            item.connect('activate', () => ext.setValue('mode', id));
            this.menu.addMenuItem(item);
            this._modeItems.set(id, item);
        }

        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        this._sound = new PopupMenu.PopupSwitchMenuItem('Play sound', false);
        this._sound.connect('toggled', (_item, state) => ext.setValue('play_sound', state));
        this.menu.addMenuItem(this._sound);
        this._test = this.menu.addAction('Send test notification', () => ext.sendTest());

        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        // Shown only when a newer release is out; installing happens in
        // Settings ▸ Diagnostics, which shows progress and the result.
        this._update = this.menu.addAction('Update available', () => ext.showPreferences());
        this._update.visible = false;
        this.menu.addAction('Claude Focus Settings…', () => ext.showPreferences());

        // `checked` flips on click (toggleMode). sync() also sets it, so ignore
        // the notifications our own updates cause.
        this.connect('notify::checked', () => {
            if (!this._syncing)
                ext.toggleEnabled(this.checked);
        });
        // Re-check on open, so installing/updating the binary or fixing the
        // config shows up without logging out.
        this.menu.connect('open-state-changed', (_menu, open) => {
            if (open)
                ext.refresh();
        });
    }

    // `info` from Cli.checkUpdate, or null to hide. Who builds from source gets
    // updates with git, so they don't get the prompt.
    setUpdate(info) {
        const show = Boolean(info?.update_available && info.channel !== 'source');
        this._update.visible = show;
        if (show)
            this._update.label.text = `Update available: ${info.latest} — open Settings`;
    }

    sync(state) {
        const ok = state.status === 'ok';
        const cfg = ok ? state.config : null;
        this._syncing = true;
        this.checked = ok && cfg.enabled;
        this._syncing = false;
        if (state.status === 'missing')
            this.subtitle = 'Not installed';
        else if (state.status === 'outdated')
            this.subtitle = 'Update needed';
        else if (state.status === 'ui-outdated')
            this.subtitle = 'Log out to finish update';
        else if (state.error)
            this.subtitle = 'Config error';
        else
            this.subtitle = cfg.enabled ? Cli.modeLabel(cfg.mode) : 'Off';

        for (const [id, item] of this._modeItems) {
            item.setOrnament(ok && cfg.mode === id
                ? PopupMenu.Ornament.CHECK : PopupMenu.Ornament.NONE);
            item.setSensitive(ok);
        }
        if (!ok || cfg.check_for_updates === false)
            this.setUpdate(null);
        this._sound.setToggleState(ok && cfg.play_sound);
        this._sound.setSensitive(ok);
        this._test.setSensitive(ok);
    }
});

const FocusIndicator = GObject.registerClass(
class FocusIndicator extends SystemIndicator {
    _init(ext) {
        super._init();
        // Small icon in the top bar, shown while claude-focus is on, unless
        // the menu of waiting sessions already shows one.
        this._icon = this._addIndicator();
        this._icon.gicon = ext.focusIcon;
        this._icon.visible = false;

        this.toggle = new FocusToggle(ext);
        this.quickSettingsItems.push(this.toggle);
    }

    sync(state, hasMenu) {
        this._icon.visible = state.status === 'ok' && state.config.enabled && !hasMenu;
        this.toggle.sync(state);
    }
});

export default class FocusByPidExtension extends Extension {
    _dbusId = null;
    _highlights = new Highlights();
    _indicator = null;
    _waiting = null;
    // Which window each session was last used in. Kept here because GNOME
    // disables extensions while the screen is locked, and that's just when
    // sessions pile up. Only ids and times, so nothing leaks.
    _sessionWindows = new Map();
    _cancellable = null;
    _unwatch = null;
    _watchedPath = null;
    _state = {status: 'missing'};
    _updateTimer = 0;
    _refocus = 0;

    enable() {
        this._impl = Gio.DBusExportedObject.wrapJSObject(IFACE_XML, this);
        this._impl.export(
            Gio.DBus.session,
            '/org/gnome/Shell/Extensions/FocusByPid'
        );

        // Only for manual calls and for older claude-focus binaries: another
        // process can get this name before us, or while the screen is locked
        // (disable() releases it), and no flag prevents that. The binary calls
        // this object through the Shell's own name, org.gnome.Shell, instead.
        this._dbusId = Gio.DBus.session.own_name(
            'org.gnome.Shell.Extensions.FocusByPid',
            Gio.BusNameOwnerFlags.NONE,
            null,
            null
        );

        // The settings UI is optional: if this Shell's Quick Settings API
        // differs, log and carry on — auto-focus over D-Bus must keep working.
        try {
            this._enableUi();
        } catch (e) {
            console.error(`claude-focus: Quick Settings toggle unavailable: ${e}`);
            this._disableUi();
        }
    }

    disable() {
        this._disableUi();
        this._highlights.clear();
        this._cancelRefocus();
        if (this._impl) {
            this._impl.unexport();
            this._impl = null;
        }
        if (this._dbusId) {
            Gio.DBus.session.unown_name(this._dbusId);
            this._dbusId = null;
        }
    }

    _enableUi() {
        this.focusIcon = Gio.icon_new_for_string(
            this.dir.get_child('claude-focus-symbolic.svg').get_path());
        this._cancellable = new Gio.Cancellable();
        this._indicator = new FocusIndicator(this);
        Main.panel.statusArea.quickSettings.addExternalIndicator(this._indicator, 2);
        this._indicator.sync(this._state, false);
        this.refresh();

        // Look for a new release a minute after login, then every 6 hours.
        // The binary caches GitHub's answer, so this asks GitHub at most once
        // per 6 hours; turned off by check_for_updates = false.
        this._updateTimer = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 60, () => {
            this._checkUpdates();
            this._updateTimer = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 6 * 60 * 60, () => {
                this._checkUpdates();
                return GLib.SOURCE_CONTINUE;
            });
            return GLib.SOURCE_REMOVE;
        });
    }

    async _checkUpdates() {
        const st = this._state;
        if (st.status !== 'ok' || st.config.check_for_updates === false)
            return;
        const info = await Cli.checkUpdate(false, this._cancellable);
        this._indicator?.toggle.setUpdate(info);
    }

    // Show or hide the menu of waiting sessions; returns whether it's shown.
    // Like the tile it's optional: a failure must not affect anything else.
    _syncWaiting(state) {
        // A binary from before the menu doesn't have the `waiting_list` key.
        const wanted = state.status === 'ok' && state.config.enabled
            && state.config.waiting_list === true;
        try {
            if (wanted && !this._waiting)
                this._waiting = new WaitingMenu(this, this._sessionWindows);
            else if (wanted)
                this._waiting.refresh();
        } catch (e) {
            console.error(`claude-focus: waiting menu unavailable: ${e}`);
        }
        if (!wanted) {
            this._waiting?.destroy();
            this._waiting = null;
        }
        return this._waiting !== null;
    }

    _disableUi() {
        this._waiting?.destroy();
        this._waiting = null;
        if (this._updateTimer)
            GLib.source_remove(this._updateTimer);
        this._updateTimer = 0;
        this._cancellable?.cancel();
        this._cancellable = null;
        this._unwatch?.();
        this._unwatch = null;
        this._watchedPath = null;
        if (this._indicator) {
            this._indicator.quickSettingsItems.forEach(item => item.destroy());
            this._indicator.destroy();
            this._indicator = null;
        }
    }

    // Re-read settings from the binary and update the tile. Also (re)starts
    // watching the config file so `claude-focus on/off` in a terminal shows up.
    async refresh() {
        const state = await Cli.loadState(this._cancellable);
        if (!this._indicator)
            return; // disabled while we were waiting
        this._state = state;
        this._indicator.sync(state, this._syncWaiting(state));
        const paths = state.status === 'ok' ? Cli.watchPathsOf(state).join('\n') : null;
        if (paths && paths !== this._watchedPath) {
            this._unwatch?.();
            this._watchedPath = paths;
            this._unwatch = Cli.watchConfig(paths.split('\n'), () => this.refresh());
        }
    }

    async toggleEnabled(wanted) {
        // The state may be stale (binary installed or updated since we last
        // looked, config fixed by hand): check again before giving up.
        if (this._state.status !== 'ok' || this._state.error)
            await this.refresh();
        if (this._state.status !== 'ok' || this._state.error) {
            // Undo the flip; Preferences explains what's wrong and how to fix it.
            this._indicator?.sync(this._state, this._waiting !== null);
            this.showPreferences();
            return;
        }
        await this._report(Cli.setEnabled(wanted));
    }

    showPreferences() {
        Main.panel.closeQuickSettings();
        this.openPreferences();
    }

    async setValue(key, value) {
        await this._report(Cli.setValue(key, value));
    }

    async sendTest() {
        await this._report(Cli.sendTest());
    }

    async _report(pending) {
        const r = await pending;
        if (!r.ok)
            Main.notifyError('Claude Focus', r.stderr || 'Command failed');
        await this.refresh();
    }

    // Not called by claude-focus: for trying things out by hand with `gdbus call`.
    ActivateByPid(pid) {
        const win = this._findBestWindowByPid(pid);
        if (!win) return false;

        const workspace = win.get_workspace();
        const activeWorkspace = global.workspace_manager.get_active_workspace();

        if (workspace && workspace !== activeWorkspace) {
            workspace.activate(global.get_current_time());
        }

        Main.activateWindow(win);
        return true;
    }

    // For manual calls and for claude-focus binaries older than
    // HighlightBySession. Current ones only call it on an extension that old.
    HighlightByPid(pid, duration_ms) {
        const win = this._findBestWindowByPid(pid);
        if (!win) return false;

        const workspace = win.get_workspace();
        const activeWorkspace = global.workspace_manager.get_active_workspace();

        // Switch workspace first only if the window lives on another one...
        if (workspace && workspace !== activeWorkspace) {
            workspace.activate(global.get_current_time());
        }
        // ...then ALWAYS raise/activate it. Previously this was inside the
        // cross-workspace branch, so a same-workspace window got a border but
        // was never raised (contradicting the README). ActivateByPid already
        // calls activateWindow unconditionally — this mirrors it.
        Main.activateWindow(win);

        this._highlights.flash(win, duration_ms || 3000);
        return true;
    }

    // The metadata.json version of the code the Shell is running, so `doctor`
    // can tell when an update is installed but not yet loaded (until relogin).
    ExtensionVersion() {
        return this.metadata.version ?? 0;
    }

    // For claude-focus binaries older than RaiseSession.
    HighlightBySession(marker, pid, duration_ms) {
        return this.RaiseSession(marker, pid, duration_ms);
    }

    // Go to the session's window and flash a border around it: see `flash` in
    // highlight.js for the look.
    RaiseSession(marker, pid, duration_ms, border_width, border_color) {
        // PID 0 means "unknown" to resolveWindow, which then matches by title only.
        const {win, certain} = resolveWindow(
            this.windows(), marker, this.terminalPid(pid),
            // Without the menu nothing is remembered, and what was may be old.
            this._waiting?.windowIdOf(marker));
        if (!win) return [false, false];

        // 4.3a: if it's already the focused window, do nothing (no flash).
        // Only report it as focused when the match is certain: the binary
        // drops the banner on that answer (4.3b), and with a guess the
        // session may live in another window, or in a background tab of this
        // one.
        if (this._isInFront(win))
            return [true, certain];

        this.raise(win, duration_ms, border_width, border_color);
        return [true, false];
    }

    // Whether RaiseSession would say "already focused", without raising
    // the window if not. Without a PID, as a match by that is never certain.
    IsSessionFocused(marker) {
        const {win, certain} = resolveWindow(this.windows(), marker, 0);
        return certain && this._isInFront(win);
    }

    // Whether the user has `win` in front and types in it. In the overview it can
    // still have the focus, but what the user types goes to the search there.
    _isInFront(win) {
        return global.display.get_focus_window() === win && !Main.overview.visible;
    }

    windows() {
        return global.get_window_actors()
            .map(actor => actor.get_meta_window())
            .filter(win => win);
    }

    // `pid` if it's a terminal's, else 0 ("unknown" to windowMatch.js).
    terminalPid(pid) {
        return this._isTerminalPid(pid) ? pid : 0;
    }

    // Go to `win`, on whichever workspace it is, and flash its border.
    raise(win, duration_ms, border_width, border_color) {
        this._cancelRefocus();
        if (Main.overview.visible)
            this._refocusAfterOverview(win);
        const workspace = win.get_workspace();
        const activeWorkspace = global.workspace_manager.get_active_workspace();
        if (workspace && workspace !== activeWorkspace) {
            workspace.activate(global.get_current_time());
        }
        Main.activateWindow(win);
        this._highlights.flash(win, duration_ms || 3000, border_width, border_color);
    }

    // Going to `win` closes the overview. If another window opened while that was
    // open, GNOME gives it the focus once the overview has closed: right after
    // logging in, that can be any program that starts by itself. So go to `win`
    // again after that.
    _refocusAfterOverview(win) {
        Main.overview.connectObject('hidden', () => {
            Main.overview.disconnectObject(this);
            // GNOME does it right after this signal.
            this._refocus = GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
                this._refocus = 0;
                // `win` may have closed meanwhile, or the user went back to the overview.
                if (this.windows().includes(win) && !Main.overview.visible &&
                    !this._isInFront(win))
                    Main.activateWindow(win);
                return GLib.SOURCE_REMOVE;
            });
        }, this);
    }

    _cancelRefocus() {
        Main.overview.disconnectObject(this);
        if (this._refocus) {
            GLib.source_remove(this._refocus);
            this._refocus = 0;
        }
    }

    // Whether `pid` is a running terminal emulator, going by its process name.
    _isTerminalPid(pid) {
        try {
            const [, bytes] = GLib.file_get_contents(`/proc/${pid}/comm`);
            const comm = new TextDecoder().decode(bytes).trimEnd();
            // Binaries from before that setting don't have it.
            return isKnownTerminal(comm, this._state.config?.extra_terminals);
        } catch {
            return false; // no such process
        }
    }

    _findBestWindowByPid(pid) {
        if (!this._isTerminalPid(pid)) return null;
        const actors = global.get_window_actors();
        const matches = [];
        for (const actor of actors) {
            const win = actor.get_meta_window();
            if (win && win.get_pid() === pid) {
                matches.push(win);
            }
        }
        if (matches.length === 0) return null;
        // Sort by most recently focused first
        matches.sort((a, b) => b.get_user_time() - a.get_user_time());
        return matches[0];
    }
}
