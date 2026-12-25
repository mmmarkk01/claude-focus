// The border that flashes around the window of an alert.
import GLib from 'gi://GLib';
import St from 'gi://St';

const WIDTH = 3;
const COLOR = '#00ff41';
const FADE_MS = 300;

// The borders on screen, at most one per window.
export class Highlights {
    _borders = new Map(); // Meta.Window → St.Widget

    // Show a border around `win` for `durationMs`, and then fade it out. It is a
    // child of the window's actor. So it goes where the window goes, is covered
    // or hidden along with it, and is destroyed when the window closes.
    flash(win, durationMs) {
        this._borders.get(win)?.destroy();
        const actor = win.get_compositor_private();
        if (!actor)
            return; // the window is closing

        const border = new St.Widget({
            style: `border: ${WIDTH}px solid ${COLOR};`,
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
        });
        this._borders.set(win, border);

        actor.add_child(border);
        place(border, win, actor);
        // Maximizing and moving to a monitor with another scale resize it too.
        win.connectObject('size-changed', () => place(border, win, actor), border);
    }

    // Remove them all, also those that are fading out.
    clear() {
        for (const border of [...this._borders.values()])
            border.destroy();
    }
}

// Put `border` around the frame of `win`, or just inside it where there's no
// room around it: at the edges of the screen, or against another window.
function place(border, win, actor) {
    const inside = win.maximized_horizontally || win.maximized_vertically || win.is_fullscreen();
    // St draws the border this much wider on a HiDPI screen.
    const width = WIDTH * St.ThemeContext.get_for_stage(global.stage).scale_factor;
    const margin = inside ? 0 : width;
    // The frame is where the window seems to be. Its actor starts at the buffer,
    // which has the window's shadow as well. Both are in pixels of the stage, but
    // an actor can scale its children, so undo that.
    const frame = win.get_frame_rect();
    const buffer = win.get_buffer_rect();
    const scale = actor.get_child_transform().get_x_scale();
    border.set_scale(1 / scale, 1 / scale);
    border.set_position(
        (frame.x - buffer.x - margin) / scale,
        (frame.y - buffer.y - margin) / scale);
    border.set_size(frame.width + 2 * margin, frame.height + 2 * margin);
}
