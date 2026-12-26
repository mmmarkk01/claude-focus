// Preferences window (opened from the Quick Settings menu or the Extensions
// app). Runs in its own process, so changes here apply the next time the window
// opens — no log-out needed. Every change is written through the claude-focus
// binary (`config set`), which validates it and keeps the file's comments.

import Adw from 'gi://Adw';
import Gdk from 'gi://Gdk';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Gtk from 'gi://Gtk';
import {ExtensionPreferences} from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';
import * as Cli from './cli.js';
import {doctorRows, howToUpdate} from './cliOutput.js';

Gio._promisify(Gtk.FileDialog.prototype, 'open', 'open_finish');

const HHMM = /^([01]\d|2[0-3]):[0-5]\d$/;

// What GNOME does with each urgency.
const URGENCIES = [
    ['low', 'Low', 'No banner, only in GNOME’s list of notifications'],
    ['normal', 'Normal', 'A banner, but not over fullscreen windows'],
    ['critical', 'Critical', 'Stays until you close it, also over fullscreen windows'],
];

// The choices for the sound of one type. NO_SOUND is what the config calls none.
const SOUNDS = ['Default', 'None', 'Custom'];
const [SOUND_DEFAULT, SOUND_NONE, SOUND_CUSTOM] = SOUNDS.keys();
const NO_SOUND = 'none';

// Put a saved text in an entry row. Setting it like that counts as an edit,
// which shows the apply button, so do without that button meanwhile.
function setText(row, text) {
    row.show_apply_button = false;
    row.text = text;
    row.show_apply_button = true;
}

export default class ClaudeFocusPreferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        const ui = new PrefsUi(window, this.metadata);
        window.connect('close-request', () => {
            ui.destroy();
            return false;
        });
    }
}

class PrefsUi {
    constructor(window, metadata) {
        this._window = window;
        this._metadata = metadata;
        this._loading = false;
        this._state = {status: 'missing'};
        this._unwatch = null;
        this._watchedPath = null;
        // Changed numbers that aren't saved yet: key -> {timer, ms}.
        this._pending = new Map();
        this._doctorRows = [];
        this._savedTerminals = '';

        window.set_default_size(640, 860);
        window.search_enabled = false;
        window.add(this._buildGeneral());
        window.add(this._buildDiagnostics());

        this.reload();
        this.runDoctor();
        this.checkUpdates(false);
    }

    destroy() {
        this._unwatch?.();
        this._unwatch = null;
        // Closing right after changing a number must still save it.
        for (const [key, {timer, number}] of this._pending) {
            GLib.source_remove(timer);
            Cli.setValue(key, number);
        }
        this._pending.clear();
    }

    // A row for the setting `key`, a number. `range` is the lowest and highest
    // one that the row shows, and the step. The setting is `unit` times that.
    _numberRow(key, unit, range, title, subtitle) {
        const row = Adw.SpinRow.new_with_range(...range);
        row.title = title;
        row.subtitle = subtitle;
        row.connect('notify::value', () => {
            if (this._loading)
                return;
            // Debounce: clicking +/- quickly shouldn't spawn a write per click.
            // Remember the value now: a reload during the wait must not
            // replace what the user picked.
            if (this._pending.has(key))
                GLib.source_remove(this._pending.get(key).timer);
            const timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 400, () => {
                const {number} = this._pending.get(key);
                this._pending.delete(key);
                this._set(key, number);
                return GLib.SOURCE_REMOVE;
            });
            this._pending.set(key, {timer, number: Math.round(row.value * unit)});
        });
        return row;
    }

    // The same for a time, which is in milliseconds and shown in seconds.
    _secondsRow(key, ...args) {
        return this._numberRow(key, 1000, ...args);
    }

    // The buttons to play and to pick a sound file. `file` returns the current
    // one, `key` is its setting.
    _soundButtons(key, file) {
        const preview = new Gtk.Button({
            icon_name: 'media-playback-start-symbolic',
            valign: Gtk.Align.CENTER,
            tooltip_text: 'Preview sound',
            css_classes: ['flat'],
        });
        preview.connect('clicked', () => this._previewSound(file()));
        const choose = new Gtk.Button({
            icon_name: 'document-open-symbolic',
            valign: Gtk.Align.CENTER,
            tooltip_text: 'Choose sound file',
            css_classes: ['flat'],
        });
        choose.connect('clicked', () => this._chooseSound(key, file()));
        return [preview, choose];
    }

    // The row for a type of notification: whether it alerts, and inside it what
    // is different for that type. `_showType` fills it in.
    _typeRow(id, title, subtitle) {
        const key = setting => `notify.${id}.${setting}`;
        const row = new Adw.ExpanderRow({title, subtitle});
        const check = new Gtk.CheckButton({valign: Gtk.Align.CENTER});
        check.update_property([Gtk.AccessibleProperty.LABEL], [title]);
        check.connect('notify::active', () => this._set('notify_types', this._selectedTypes()));
        row.add_prefix(check);

        const urgency = new Adw.ComboRow({
            title: 'Urgency',
            model: Gtk.StringList.new(['Default', ...URGENCIES.map(([, label]) => label)]),
        });
        urgency.connect('notify::selected', () =>
            this._setOrUnset(key('urgency'), URGENCIES[urgency.selected - 1]?.[0]));
        row.add_row(urgency);

        const text = new Adw.EntryRow({title: 'Title', show_apply_button: true});
        text.connect('apply', () => this._setOrUnset(key('title'), text.text.trim()));
        row.add_row(text);

        const sound = new Adw.ComboRow({
            title: 'Sound',
            subtitle_lines: 1,
            model: Gtk.StringList.new(SOUNDS),
        });
        const ownFile = () => {
            const own = this._state.config?.notify?.[id]?.sound;
            return own === NO_SOUND ? undefined : own;
        };
        sound.connect('notify::selected', () => {
            if (this._loading)
                return;
            if (sound.selected === SOUND_CUSTOM)
                this._chooseSound(key('sound'), ownFile());
            else
                this._setOrUnset(key('sound'), sound.selected === SOUND_NONE ? NO_SOUND : null);
        });
        const soundButtons = this._soundButtons(key('sound'), ownFile);
        for (const button of soundButtons)
            sound.add_suffix(button);
        row.add_row(sound);

        const dnd = new Adw.SwitchRow({title: 'Alert during Do Not Disturb'});
        dnd.connect('notify::active', () => this._setOrUnset(key('ignore_dnd'), dnd.active));
        row.add_row(dnd);

        return {row, check, urgency, text, savedText: '', sound, soundButtons, dnd};
    }

    // Show the settings of type `id` in its row. Only while `_loading`.
    _showType(id, {config, type_defaults: allDefaults}) {
        const type = this._types.get(id);
        const alerts = config.notify_types.includes(id);
        type.check.active = alerts;
        // Older binaries have no settings per type: nothing to change.
        const defaults = allDefaults?.[id];
        if (!defaults) {
            for (const option of [type.urgency, type.text, type.sound, type.dnd])
                option.sensitive = false;
            return;
        }

        const own = config.notify[id] ?? {};
        const urgency = URGENCIES.find(([name]) => name === (own.urgency ?? defaults.urgency));
        const defaultLabel = `Default (${URGENCIES.find(([name]) => name === defaults.urgency)[1]})`;
        if (type.urgency.model.get_string(0) !== defaultLabel)
            type.urgency.model.splice(0, 1, [defaultLabel]); // also makes it sensitive
        type.urgency.selected = own.urgency ? URGENCIES.indexOf(urgency) + 1 : 0;
        type.urgency.subtitle = urgency[2];
        type.urgency.sensitive = alerts;

        type.text.title = GLib.markup_escape_text(`Title (default: ${defaults.title})`, -1);
        // Leave alone what is being typed.
        const text = own.title ?? '';
        if (type.savedText !== text)
            setText(type.text, text);
        type.savedText = text;
        type.text.sensitive = alerts;

        const hasFile = Boolean(own.sound) && own.sound !== NO_SOUND;
        if (own.sound)
            type.sound.selected = hasFile ? SOUND_CUSTOM : SOUND_NONE;
        else
            type.sound.selected = SOUND_DEFAULT;
        type.sound.sensitive = alerts && config.play_sound;
        type.sound.subtitle = config.play_sound
            ? GLib.markup_escape_text(hasFile ? own.sound : '', -1)
            : 'Needs “Play sound”';
        for (const button of type.soundButtons)
            button.visible = hasFile;

        const isCritical = urgency[0] === 'critical';
        type.dnd.active = own.ignore_dnd ?? false;
        type.dnd.sensitive = alerts && isCritical;
        type.dnd.subtitle = isCritical ? 'Quiet hours still count' : 'Needs urgency “Critical”';
    }

    // ---- General page -------------------------------------------------------

    _buildGeneral() {
        const page = new Adw.PreferencesPage({title: 'General', icon_name: 'preferences-system-symbolic'});

        // Shown instead of the settings when the binary is missing/outdated.
        this._problemGroup = new Adw.PreferencesGroup();
        this._problemRow = new Adw.ActionRow({title: '', subtitle: '', subtitle_selectable: true});
        this._problemRow.add_prefix(new Gtk.Image({icon_name: 'dialog-warning-symbolic'}));
        this._problemGroup.add(this._problemRow);
        page.add(this._problemGroup);

        const main = new Adw.PreferencesGroup();
        this._enabledRow = new Adw.SwitchRow({title: 'Claude Focus'});
        this._enabledRow.connect('notify::active', () =>
            this._write(() => Cli.setEnabled(this._enabledRow.active)));
        main.add(this._enabledRow);
        page.add(main);
        this._mainGroup = main;

        // Groups below the master switch fade (but stay editable) while it's off.
        this._settingsGroups = [];

        const behaviour = new Adw.PreferencesGroup({title: 'Behaviour'});
        this._modeRow = new Adw.ComboRow({
            title: 'Mode',
            subtitle: 'What happens when Claude needs you',
            model: Gtk.StringList.new(Cli.MODES.map(([, label]) => label)),
        });
        this._modeRow.connect('notify::selected', () =>
            this._set('mode', Cli.MODES[this._modeRow.selected][0]));
        behaviour.add(this._modeRow);
        page.add(behaviour);
        this._settingsGroups.push(behaviour);

        const waiting = new Adw.PreferencesGroup({title: 'Waiting sessions'});
        this._waitingRow = new Adw.SwitchRow({
            title: 'Show in top bar',
            subtitle: 'A menu of the sessions that need you',
        });
        this._waitingRow.connect('notify::active', () =>
            this._set('waiting_list', this._waitingRow.active));
        waiting.add(this._waitingRow);
        this._detailsRow = new Adw.SwitchRow({
            title: 'Show details',
            subtitle: 'The command or question each session is waiting on',
        });
        this._detailsRow.connect('notify::active', () =>
            this._set('waiting_details', this._detailsRow.active));
        waiting.add(this._detailsRow);
        page.add(waiting);
        this._settingsGroups.push(waiting);

        const types = new Adw.PreferencesGroup({
            title: 'Alert me for',
            description: 'Which events alert you. Open one to change its banner and sound.',
        });
        this._types = new Map();
        for (const [id, title, subtitle] of Cli.TYPES) {
            const {row, ...type} = this._typeRow(id, title, subtitle);
            types.add(row);
            this._types.set(id, type);
        }
        page.add(types);
        this._settingsGroups.push(types);

        const alerts = new Adw.PreferencesGroup({title: 'Alerts'});
        this._delayRow = this._secondsRow('alert_delay_ms', [0, 10, 0.5], 'Alert after',
            'Seconds a prompt or question must stay open first. Needs “Show in top bar”.');
        alerts.add(this._delayRow);
        this._intervalRow = this._secondsRow('alert_interval_ms', [0, 600, 1], 'Raise and ring again after',
            'Seconds. Until then, other alerts of the same kind only show a banner.');
        alerts.add(this._intervalRow);
        // The banner gets this timeout too, but GNOME ignores it.
        this._timeoutRow = this._secondsRow('notification_timeout_ms', [1, 60, 1], 'Flash the border for',
            'Seconds. How long the banner stays is up to GNOME.');
        alerts.add(this._timeoutRow);
        this._widthRow = this._numberRow('border_width', 1, [0, 50, 1], 'Border width',
            'Pixels. With 0 there is no border.');
        alerts.add(this._widthRow);
        this._colorRow = new Adw.ActionRow({title: 'Border color'});
        const resetColor = new Gtk.Button({
            icon_name: 'edit-undo-symbolic',
            valign: Gtk.Align.CENTER,
            tooltip_text: 'Default color',
            css_classes: ['flat'],
        });
        resetColor.connect('clicked', () => this._write(() => Cli.unsetValue('border_color')));
        this._colorButton = new Gtk.ColorDialogButton({
            valign: Gtk.Align.CENTER,
            dialog: new Gtk.ColorDialog({title: 'Border color', with_alpha: false}),
        });
        this._colorButton.connect('notify::rgba', () => {
            const {red, green, blue} = this._colorButton.rgba;
            const hex = [red, green, blue].map(part =>
                Math.round(part * 255).toString(16).padStart(2, '0'));
            this._set('border_color', `#${hex.join('')}`);
        });
        this._colorRow.add_suffix(resetColor);
        this._colorRow.add_suffix(this._colorButton);
        this._colorRow.activatable_widget = this._colorButton;
        alerts.add(this._colorRow);

        this._soundRow = new Adw.SwitchRow({title: 'Play sound'});
        this._soundRow.connect('notify::active', () => this._set('play_sound', this._soundRow.active));
        alerts.add(this._soundRow);

        this._soundFileRow = new Adw.ActionRow({title: 'Sound file', subtitle_lines: 1});
        for (const button of this._soundButtons('sound_file', () => this._state.config?.sound_file))
            this._soundFileRow.add_suffix(button);
        alerts.add(this._soundFileRow);
        page.add(alerts);
        this._settingsGroups.push(alerts);

        const quiet = new Adw.PreferencesGroup({
            title: 'Quiet hours',
            description: 'No banner or sound during this window; auto-focus still runs',
        });
        this._quietRow = new Adw.ExpanderRow({title: 'Quiet hours', show_enable_switch: true});
        this._quietFrom = new Adw.EntryRow({title: 'From (HH:MM)', show_apply_button: true});
        this._quietTo = new Adw.EntryRow({title: 'To (HH:MM)', show_apply_button: true});
        this._quietRow.add_row(this._quietFrom);
        this._quietRow.add_row(this._quietTo);
        this._quietRow.connect('notify::enable-expansion', () => {
            if (this._loading)
                return;
            if (this._quietRow.enable_expansion)
                this._applyQuietHours();
            else
                this._write(() => Cli.unsetValue('quiet_hours'));
        });
        this._quietFrom.connect('apply', () => this._applyQuietHours());
        this._quietTo.connect('apply', () => this._applyQuietHours());
        quiet.add(this._quietRow);
        page.add(quiet);
        this._settingsGroups.push(quiet);

        const terminals = new Adw.PreferencesGroup({
            title: 'Terminals',
            description: 'claude-focus knows the usual ones. To check yours, run “claude-focus doctor” in it: that also shows which name to add, such as “code” for VS Code.',
        });
        this._terminalsRow = new Adw.EntryRow({
            title: 'Other terminals, separated by commas',
            show_apply_button: true,
        });
        this._terminalsRow.connect('apply', () =>
            this._set('extra_terminals', this._terminalsRow.text));
        terminals.add(this._terminalsRow);
        page.add(terminals);
        this._settingsGroups.push(terminals);

        const file = new Adw.PreferencesGroup();
        this._fileRow = new Adw.ActionRow({title: 'Config file', subtitle_selectable: true});
        const open = new Gtk.Button({label: 'Open', valign: Gtk.Align.CENTER});
        open.connect('clicked', () => this._openFile(this._state.path));
        this._fileRow.add_suffix(open);
        file.add(this._fileRow);
        page.add(file);
        this._fileGroup = file;

        return page;
    }

    // ---- Diagnostics page ---------------------------------------------------

    _buildDiagnostics() {
        const page = new Adw.PreferencesPage({title: 'Diagnostics', icon_name: 'utilities-terminal-symbolic'});

        const updates = new Adw.PreferencesGroup({title: 'Updates'});
        const checkNow = new Gtk.Button({label: 'Check now', valign: Gtk.Align.CENTER, css_classes: ['flat']});
        checkNow.connect('clicked', () => this.checkUpdates(true));
        updates.set_header_suffix(checkNow);
        this._updateRow = new Adw.ActionRow({title: 'Checking for updates…', subtitle_selectable: true});
        this._updateNotes = new Gtk.Button({
            icon_name: 'web-browser-symbolic',
            valign: Gtk.Align.CENTER,
            tooltip_text: 'Release notes',
            css_classes: ['flat'],
            visible: false,
        });
        this._updateNotes.connect('clicked', () => {
            if (this._updateInfo?.release_url)
                new Gtk.UriLauncher({uri: this._updateInfo.release_url}).launch(this._window, null, null);
        });
        this._updateInstall = new Gtk.Button({
            label: 'Install',
            valign: Gtk.Align.CENTER,
            css_classes: ['suggested-action'],
            visible: false,
        });
        this._updateInstall.connect('clicked', () =>
            this._updateInfo.channel === 'release' ? this._installUpdate() : this._downloadUpdate());
        this._updateRow.add_suffix(this._updateNotes);
        this._updateRow.add_suffix(this._updateInstall);
        updates.add(this._updateRow);
        this._autoUpdateRow = new Adw.SwitchRow({
            title: 'Check automatically',
            subtitle: 'The Quick Settings tile asks GitHub about every 6 hours',
        });
        this._autoUpdateRow.connect('notify::active', () =>
            this._set('check_for_updates', this._autoUpdateRow.active));
        updates.add(this._autoUpdateRow);
        page.add(updates);

        const test = new Adw.PreferencesGroup({title: 'Test'});
        const testRow = new Adw.ActionRow({
            title: 'Send test notification',
            subtitle: 'Fires a permission-prompt alert through the real path',
        });
        const send = new Gtk.Button({label: 'Send', valign: Gtk.Align.CENTER, css_classes: ['suggested-action']});
        send.connect('clicked', async () => {
            const r = await Cli.sendTest();
            if (!r.ok)
                this._toast(r.stderr || 'Test failed');
        });
        testRow.add_suffix(send);
        test.add(testRow);
        page.add(test);

        this._doctorGroup = new Adw.PreferencesGroup({
            title: 'Health check',
            description: 'Output of claude-focus doctor',
        });
        const rerun = new Gtk.Button({label: 'Re-run', valign: Gtk.Align.CENTER, css_classes: ['flat']});
        rerun.connect('clicked', () => this.runDoctor());
        this._doctorGroup.set_header_suffix(rerun);
        page.add(this._doctorGroup);

        const log = new Adw.PreferencesGroup({title: 'Debug log'});
        this._logRow = new Adw.SwitchRow({
            title: 'Keep a debug log',
            subtitle: 'What every alert does and why, for when one doesn’t come. Leaves out what Claude asks or says.',
        });
        this._logRow.connect('notify::active', () => this._set('debug_log', this._logRow.active));
        log.add(this._logRow);
        this._logFileRow = new Adw.ActionRow({title: 'Log file', subtitle_selectable: true});
        const openLog = new Gtk.Button({label: 'Open', valign: Gtk.Align.CENTER});
        openLog.connect('clicked', () => this._openFile(this._state.debug_log_path));
        this._logFileRow.add_suffix(openLog);
        const deleteLog = new Gtk.Button({
            icon_name: 'user-trash-symbolic',
            valign: Gtk.Align.CENTER,
            tooltip_text: 'Delete the log',
            css_classes: ['flat'],
        });
        deleteLog.connect('clicked', () => this._deleteLog());
        this._logFileRow.add_suffix(deleteLog);
        log.add(this._logFileRow);
        page.add(log);

        const about = new Adw.PreferencesGroup();
        this._versionRow = new Adw.ActionRow({title: 'Version', subtitle_selectable: true});
        about.add(this._versionRow);
        about.add(new Adw.ActionRow({title: 'License', subtitle: 'MIT', subtitle_selectable: true}));
        page.add(about);

        return page;
    }

    // ---- Updates --------------------------------------------------------------

    async checkUpdates(refresh) {
        this._updateRow.title = 'Checking for updates…';
        this._updateRow.subtitle = '';
        const info = await Cli.checkUpdate(refresh);
        this._updateInfo = info;
        const esc = t => GLib.markup_escape_text(String(t), -1);
        this._updateInstall.visible = false;
        this._updateNotes.visible = Boolean(info.release_url);
        if (info.error) {
            this._updateRow.title = "Couldn't check for updates";
            this._updateRow.subtitle = esc(info.error);
        } else if (!info.latest) {
            this._updateRow.title = 'No release published yet';
            this._updateRow.subtitle = esc(`You have claude-focus ${info.current}`);
        } else if (info.update_available) {
            this._updateRow.title = esc(`Update available: ${info.latest}`);
            const downloads = ['deb', 'rpm'].includes(info.channel);
            this._updateRow.subtitle = esc(info.channel === 'release' || downloads
                ? `You have ${info.current}`
                : `You have ${info.current}, ${howToUpdate(info)}`);
            this._updateInstall.visible = info.channel === 'release' || downloads;
            this._updateInstall.sensitive = true;
            this._updateInstall.label = downloads ? 'Download' : 'Install';
        } else {
            this._updateRow.title = 'Up to date';
            this._updateRow.subtitle = esc(`claude-focus ${info.current}`);
        }
    }

    async _installUpdate() {
        this._updateInstall.sensitive = false;
        this._updateInstall.label = 'Installing…';
        const r = await Cli.installUpdate();
        this._updateInstall.visible = false;
        if (r.error) {
            this._toast(r.error);
            await this.checkUpdates(false);
            return;
        }
        this._updateRow.title = GLib.markup_escape_text(`Updated to ${r.to}`, -1);
        this._updateRow.subtitle = r.relogin_needed
            ? 'Log out and back in to finish (the GNOME extension changed), then reopen this window.'
            : 'Close and reopen this window to use the new version.';
        this.runDoctor();
    }

    // Installing a package takes the administrator's password, so that part is up
    // to the user.
    async _downloadUpdate() {
        this._updateInstall.sensitive = false;
        this._updateInstall.label = 'Downloading…';
        const folder = GLib.get_user_special_dir(GLib.UserDirectory.DIRECTORY_DOWNLOAD) ?? GLib.get_home_dir();
        const r = await Cli.downloadUpdate(folder);
        this._updateInstall.visible = false;
        if (r.error) {
            this._toast(r.error);
            await this.checkUpdates(false);
            return;
        }
        this._updateRow.title = GLib.markup_escape_text(`Downloaded ${r.version}`, -1);
        this._updateRow.subtitle = GLib.markup_escape_text(`To install it, run this and then log out and back in:\n${r.install}`, -1);
    }

    async runDoctor() {
        const rows = doctorRows(await Cli.doctor());
        for (const row of this._doctorRows)
            this._doctorGroup.remove(row);
        this._doctorRows = [];

        for (const {level, label, note} of rows) {
            const row = new Adw.ActionRow({title: GLib.markup_escape_text(label, -1), subtitle: GLib.markup_escape_text(note, -1)});
            const icon = {
                pass: 'emblem-ok-symbolic',
                warn: 'dialog-warning-symbolic',
                fail: 'dialog-error-symbolic',
            }[level];
            const image = new Gtk.Image({icon_name: icon});
            image.add_css_class({pass: 'success', warn: 'warning', fail: 'error'}[level]);
            row.add_prefix(image);
            this._doctorGroup.add(row);
            this._doctorRows.push(row);
        }
    }

    // ---- State --------------------------------------------------------------

    async reload() {
        const state = await Cli.loadState();
        this._state = state;
        const ok = state.status === 'ok';

        const warnings = ok ? state.warnings ?? [] : [];
        this._problemGroup.visible = !ok || Boolean(state.error) || warnings.length > 0;
        if (state.status === 'missing') {
            this._problemRow.title = 'claude-focus is not installed';
            this._problemRow.subtitle = 'The binary was not found in ~/.local/bin or on PATH. Run make install (or scripts/install.sh) from the claude-focus repo.';
        } else if (state.status === 'outdated') {
            this._problemRow.title = 'claude-focus needs updating';
            this._problemRow.subtitle = 'The installed binary is older than this settings window. Run make update from the claude-focus repo.';
        } else if (state.status === 'ui-outdated') {
            this._problemRow.title = 'This settings window is out of date';
            this._problemRow.subtitle = 'The installed claude-focus is newer than this window. Run make update (or the new release\'s install.sh), then reopen this window; log out and back in to update the Quick Settings tile.';
        } else if (state.error) {
            this._problemRow.title = 'The config file has an error';
            this._problemRow.subtitle = GLib.markup_escape_text(
                `${state.error}\nDefaults are in use. Fix the file by hand, then reopen this window.`, -1);
        } else if (warnings.length) {
            // Not fatal: the other settings work.
            this._problemRow.title = 'A setting in the config file can’t be used';
            this._problemRow.subtitle = GLib.markup_escape_text(warnings.join('\n'), -1);
        }

        for (const w of [this._mainGroup, ...this._settingsGroups, this._autoUpdateRow, this._logRow])
            w.sensitive = ok && !state.error;
        // Also with an error in the config: these files help to fix it.
        this._fileGroup.sensitive = ok;
        this._logFileRow.visible = Boolean(state.debug_log_path);
        this._logFileRow.subtitle = GLib.markup_escape_text(state.debug_log_path ?? '', -1);
        this._versionRow.subtitle = `claude-focus ${ok ? state.version : 'unknown'} · extension v${this._metadata.version}`;
        if (!ok)
            return;

        const c = state.config;
        this._loading = true;
        try {
            this._enabledRow.active = c.enabled;
            this._enabledRow.subtitle = c.enabled
                ? 'On · alerts when Claude Code needs you'
                : 'Off · the hook stays installed but does nothing';
            for (const g of this._settingsGroups)
                g.opacity = c.enabled ? 1 : 0.55;

            this._modeRow.selected = Math.max(0, Cli.MODES.findIndex(([m]) => m === c.mode));
            for (const id of this._types.keys())
                this._showType(id, state);
            // Don't overwrite a change that's still waiting to be saved.
            if (!this._pending.has('notification_timeout_ms'))
                this._timeoutRow.value = Math.round(c.notification_timeout_ms / 1000);
            // Older binaries don't have these keys: nothing to switch.
            if (!this._pending.has('border_width'))
                this._widthRow.value = c.border_width ?? 3;
            this._widthRow.sensitive = c.border_width !== undefined;
            const color = new Gdk.RGBA();
            color.parse(c.border_color ?? '#00ff41');
            this._colorButton.rgba = color;
            this._colorRow.sensitive = c.border_width !== undefined;
            if (!this._pending.has('alert_delay_ms'))
                this._delayRow.value = (c.alert_delay_ms ?? 0) / 1000;
            this._delayRow.sensitive = c.alert_delay_ms !== undefined && c.waiting_list;
            if (!this._pending.has('alert_interval_ms'))
                this._intervalRow.value = (c.alert_interval_ms ?? 0) / 1000;
            this._intervalRow.sensitive = c.alert_interval_ms !== undefined;
            this._waitingRow.sensitive = c.waiting_list !== undefined;
            this._waitingRow.active = c.waiting_list ?? false;
            this._detailsRow.sensitive = c.waiting_list ?? false;
            this._detailsRow.active = c.waiting_details ?? false;
            this._soundRow.active = c.play_sound;
            this._soundFileRow.subtitle = GLib.markup_escape_text(c.sound_file ?? '(none)', -1);
            this._soundFileRow.sensitive = c.play_sound;

            // `config get --json` only reports well-formed windows, but parse
            // defensively: assigning undefined to .text throws.
            const [from = '22:00', to = '08:00'] = (c.quiet_hours ?? '22:00-08:00').split('-');
            this._quietRow.enable_expansion = Boolean(c.quiet_hours);
            this._quietRow.expanded = Boolean(c.quiet_hours);
            this._quietFrom.text = from;
            this._quietTo.text = to;
            this._quietFrom.remove_css_class('error');
            this._quietTo.remove_css_class('error');

            // Leave alone what is being typed.
            const terminals = c.extra_terminals?.join(', ') ?? '';
            if (this._savedTerminals !== terminals)
                setText(this._terminalsRow, terminals);
            this._savedTerminals = terminals;
            this._terminalsRow.sensitive = c.extra_terminals !== undefined;

            this._fileRow.subtitle = GLib.markup_escape_text(state.path, -1);
            // Older binaries don't report the key: treat as on (the default).
            this._autoUpdateRow.active = c.check_for_updates ?? true;
            this._logRow.active = c.debug_log ?? false;
            if (c.debug_log === undefined)
                this._logRow.sensitive = false; // older binaries can't keep a log
        } finally {
            this._loading = false;
        }

        // Pick up changes from the Quick Settings toggle or the terminal.
        const paths = Cli.watchPathsOf(state).join('\n');
        if (paths !== this._watchedPath) {
            this._unwatch?.();
            this._watchedPath = paths;
            this._unwatch = Cli.watchConfig(paths.split('\n'), () => this.reload());
        }
    }

    _set(key, value) {
        this._write(() => Cli.setValue(key, value));
    }

    // Without a value (or with `false`), go back to the default.
    _setOrUnset(key, value) {
        this._write(() => value ? Cli.setValue(key, value) : Cli.unsetValue(key));
    }

    // `command` is a function so nothing runs while reload() is pushing saved
    // values into the widgets (which fires their change signals).
    async _write(command) {
        if (this._loading)
            return;
        const r = await command();
        if (!r.ok)
            this._toast(r.stderr || 'Could not save');
        await this.reload(); // shows the saved value (or reverts on failure)
    }

    _selectedTypes() {
        return Cli.TYPES.map(([id]) => id)
            .filter(id => this._types.get(id).check.active)
            .join(',');
    }

    _applyQuietHours() {
        if (this._loading || !this._quietRow.enable_expansion)
            return;
        const from = this._quietFrom.text.trim();
        const to = this._quietTo.text.trim();
        let valid = true;
        for (const [row, v] of [[this._quietFrom, from], [this._quietTo, to]]) {
            if (HHMM.test(v)) {
                row.remove_css_class('error');
            } else {
                row.add_css_class('error');
                valid = false;
            }
        }
        if (valid)
            this._set('quiet_hours', `${from}-${to}`);
        else
            this._toast('Use 24-hour HH:MM, e.g. 22:00');
    }

    _openFile(path) {
        if (!path)
            return;
        const file = Gio.File.new_for_path(path);
        if (file.query_exists(null))
            new Gtk.FileLauncher({file}).launch(this._window, null, null);
        else
            this._toast('That file doesn’t exist yet');
    }

    // The log, and the one before it (see `open_at` in src/debug_log.rs).
    _deleteLog() {
        const log = this._state.debug_log_path;
        let message = 'There is no log to delete';
        for (const path of [log, `${log}.old`]) {
            try {
                if (Gio.File.new_for_path(path).delete(null))
                    message = 'Log deleted';
            } catch (e) {
                if (!e.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.NOT_FOUND)) {
                    message = `Could not delete the log: ${e.message}`;
                    break;
                }
            }
        }
        this._toast(message);
    }

    async _previewSound(file) {
        if (!file)
            return;
        const r = await Cli.run(['play-sound', file]);
        if (!r.ok)
            this._toast(r.stderr.replace(/^claude-focus: /, '') || 'Could not play the sound');
        else if (!r.stdout)
            this._toast('The preview needs a newer claude-focus');
    }

    async _chooseSound(key, current) {
        const filter = new Gtk.FileFilter({name: 'Audio files'});
        filter.add_mime_type('audio/*');
        const filters = new Gio.ListStore({item_type: Gtk.FileFilter});
        filters.append(filter);
        const dialog = new Gtk.FileDialog({title: 'Choose sound file', filters});
        if (current)
            dialog.initial_file = Gio.File.new_for_path(current);
        let path = null;
        try {
            path = (await dialog.open(this._window, null))?.get_path();
        } catch {
            // Dismissed.
        }
        if (path)
            this._set(key, path);
        else
            this.reload(); // “Custom” may be selected without a file
    }

    _toast(text) {
        this._window.add_toast(new Adw.Toast({title: GLib.markup_escape_text(text, -1), timeout: 5}));
    }
}
