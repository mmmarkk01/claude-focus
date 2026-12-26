// The border that flashes around the window of an alert.
import GLib from 'gi://GLib';
import St from 'gi://St';

const FADE_MS = 300;

// The borders on screen, at most one per window.
export class Highlights {
    _borders = new Map(); // Meta.Window → St.Widget

    // Show a border around `win` for `durationMs`, and then fade it out. It is a
    // child of the window's actor. So it goes where the window goes, is covered
    // or hidden along with it, and is destroyed when the window closes. `width` is
    // in pixels, and `color` is 0xRRGGBB. The defaults are for callers from before
    // those were settings.
    flash(win, durationMs, width = 3, color = 0x00ff41) {
        this._borders.get(win)?.destroy();
        const actor = win.get_compositor_private();
        if (!actor || !width)
            return; // the window is closing, or the user wants no border

        const border = new St.Widget({
            style: `border: ${width}px solid #${color.toString(16).padStart(6, '0')};`,
            reactive: false,
        });
        let timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, durationMs, () => {
            timer = 0;
            border.ease({
                opacity: 0,
                duration: FADE_MS,
                onComplete: () => border.destroy(),
            });
            return GLib.SOURCE_REMOVE;
        });
        border.connect('destroy', () => {
            if (timer)
                GLib.source_remove(timer);
            this._borders.delete(win);
            // For an X11 window without a shadow, GNOME redraws only the window
            // itself, and the border would stay on the screen.
            global.window_group.queue_redraw();
        });
        this._borders.set(win, border);

        actor.add_child(border);
        const update = () => place(border, width, win, actor);
        update();
        win.connectObject('size-changed', update, 'position-changed', update, border);
    }

    // Remove them all, also those that are fading out.
    clear() {
        for (const border of [...this._borders.values()])
            border.destroy();
    }
}

// Put `border`, which is this wide, around the frame of `win`. On a side without
// room for it, at the edge of the screen or against the top bar or a dock, it goes
// just inside.
function place(border, borderWidth, win, actor) {
    if (win.get_monitor() < 0)
        return; // no screen connected: asking for the work area would crash GNOME

    // St draws the border this much wider on a HiDPI screen.
    const width = borderWidth * St.ThemeContext.get_for_stage(global.stage).scale_factor;
    const frame = win.get_frame_rect();
    const area = win.get_work_area_current_monitor();
    const margin = room => room < width ? 0 : width;
    const left = margin(frame.x - area.x);
    const top = margin(frame.y - area.y);
    const right = margin(area.x + area.width - frame.x - frame.width);
    const bottom = margin(area.y + area.height - frame.y - frame.height);

    // The frame is where the window seems to be. Its actor starts at the buffer,
    // which has the window's shadow as well. Both are in pixels of the stage, but
    // an actor can scale its children, so undo that.
    const buffer = win.get_buffer_rect();
    const scale = actor.get_child_transform().get_x_scale();
    border.set_scale(1 / scale, 1 / scale);
    border.set_position(
        (frame.x - buffer.x - left) / scale,
        (frame.y - buffer.y - top) / scale);
    border.set_size(frame.width + left + right, frame.height + top + bottom);
}
