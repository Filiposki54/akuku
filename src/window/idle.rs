//! The window without a picture: the lid is shut, and the one thing to do next is on it: the code to
//! scan. Everything else waits behind Help. Under the lid the eye looks for the phone.

use super::eyelid::{Pose, Shape, Skin, Stage, mix};
use super::{
    Align, BannerHit, BannerLayout, Board, Font, INK, Mark, Op, Qr, RED, Rect, SOFT, TextColors,
    WHITE, draw_banner,
};
use crate::draw::{self, Canvas};
use crate::i18n::Text;
use crate::shared::Link;
use crate::update::BannerView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mood {
    /// The person has something to do: scan the code, plug in, allow.
    Scan,
    /// The phone is on its way, or on its way back.
    Wait,
}

/// One line of the status list: the phone is connected, the camera did not start.
#[derive(Debug)]
pub(super) struct Status {
    pub(super) mark: Mark,
    pub(super) text: String,
}

impl Status {
    pub(super) fn works(text: String) -> Status {
        Status {
            mark: Mark::Works,
            text,
        }
    }

    pub(super) fn fails(text: String) -> Status {
        Status {
            mark: Mark::Fails,
            text,
        }
    }
}

/// A failure the app really sees: what broke, and the detail it knows.
pub(super) struct Fault {
    pub(super) headline: &'static str,
    pub(super) detail: String,
}

impl Fault {
    pub(super) fn new(headline: &'static str, detail: impl Into<String>) -> Fault {
        Fault {
            headline,
            detail: detail.into(),
        }
    }

    /// An ink board `width` pixels wide: the red mark, the headline and then the detail, wrapped so
    /// none of it is lost.
    fn board(&self, s: f32, width: f32) -> Board {
        let pad = 14.0 * s;
        let mut board = Board::new(s, width - pad, TextColors::DARK);
        let radius = 9.0 * s;
        board.ops.push(Op::Disc {
            x: pad + radius,
            y: pad + 10.0 * s,
            r: radius,
            paint: (RED, 1.0),
        });
        let bang = 12.0 * s;
        board.ops.push(Op::Text {
            font: Font::ExtraBold,
            size: bang,
            x: pad + radius - Font::ExtraBold.measure(bang, 0.0, "!") / 2.0,
            y: pad + 10.0 * s + bang * 0.36,
            tracking: 0.0,
            color: (WHITE, 1.0),
            text: "!".into(),
        });
        board.y = pad;
        let indent = pad + 2.0 * radius + 9.0 * s;
        board.text(
            Font::Bold,
            15.0 * s,
            (WHITE, 1.0),
            Align::Left,
            indent,
            self.headline,
        );
        board.gap(3.0 * s);
        board.text(
            Font::Regular,
            13.0 * s,
            (SOFT, 1.0),
            Align::Left,
            indent,
            &self.detail,
        );
        board.gap(pad - 2.0 * s);
        let paint = (INK, 1.0);
        let (w, h, r) = (width, board.y, 14.0 * s);
        board.ops.insert(
            0,
            Op::Rect {
                x: 0.0,
                y: 0.0,
                w,
                h,
                r,
                paint,
            },
        );
        board
    }
}

/// Where everything on the lid goes, before any of it is drawn.
#[derive(Default)]
pub(super) struct Places {
    /// The code with its quiet zone.
    pub(super) code: Option<Rect>,
    pub(super) boards: Vec<(f32, f32, Board)>,
}

impl Places {
    fn put(&mut self, x: f32, y: f32, board: Board) {
        self.boards.push((x, y, board));
    }

    fn draw(&self, c: &mut Canvas, qr: Option<&Qr>, skin: &Skin, dx: f32, dy: f32) {
        if let (Some(qr), Some(r)) = (qr, &self.code) {
            qr.draw(c, r.x + dx, r.y + dy, r.w, skin);
        }
        for (x, y, board) in &self.boards {
            board.draw(c, x + dx, y + dy);
        }
    }
}

/// What the window shows while there is no picture yet.
pub(super) struct Idle {
    pub(super) text: &'static Text,
    pub(super) mood: Mood,
    /// The big line along the edge of the lid.
    pub(super) slogan: &'static str,
    /// The few words in the top left corner.
    pub(super) status: &'static str,
    pub(super) title: String,
    pub(super) notes: Vec<String>,
    /// The notes ask for something the phone needs first.
    pub(super) warn: bool,
    /// The code says it all, so there is no message beside it.
    pub(super) plain: bool,
    /// No phone is plugged in, so the cable is another way in.
    pub(super) other: bool,
    /// Somebody asked for the steps, the other ways in and the camera's name.
    pub(super) help: bool,
    /// What still works and what broke, instead of the title.
    pub(super) statuses: Vec<Status>,
    pub(super) fault: Option<Fault>,
    pub(super) device: Option<String>,
}

impl Idle {
    /// The baseline of the big word, as a part of the window's height.
    pub(super) const WORD: f32 = 0.31;

    pub(super) fn new(text: &'static Text) -> Idle {
        Idle {
            text,
            mood: Mood::Scan,
            slogan: text.lid_scan,
            status: text.status_waiting_for_phone,
            title: String::new(),
            notes: Vec::new(),
            warn: false,
            plain: false,
            other: false,
            help: false,
            statuses: Vec::new(),
            fault: None,
            device: None,
        }
    }

    /// How the phone is connected, in a few words.
    pub(super) fn path(link: Link) -> &'static str {
        match link {
            Link::Usb => "USB",
            Link::Wifi => "Wi-Fi",
            Link::Cable => "iPhone cable",
            Link::None => "no link",
        }
    }

    /// Nothing stands beside the code.
    pub(super) fn alone(&self) -> bool {
        self.plain && self.fault.is_none()
    }

    /// What the app says beside the code. Something new to say puts the help away.
    pub(super) fn says(&self) -> String {
        let mut says = self.title.clone();
        let fault = self.fault.iter().flat_map(|f| [f.headline, &f.detail]);
        says.extend(self.notes.iter().map(String::as_str).chain(fault));
        says
    }

    /// What to do, or what the app sees, unless the code alone says it.
    fn message(&self, scale: f32, width: f32, colors: TextColors) -> Board {
        let mut board = Board::new(scale, width, colors);
        if self.plain {
            return board;
        }
        if self.statuses.is_empty() {
            let color = board.title();
            board.text(
                Font::Bold,
                20.0 * scale,
                color,
                Align::Left,
                0.0,
                &self.title,
            );
        } else {
            // A failure the app really sees: what still works, and what broke.
            board.label(self.text.label_status);
            for status in &self.statuses {
                board.gap(12.0 * scale);
                board.status(status.mark, &status.text);
            }
            board.gap(6.0 * scale);
        }
        for note in &self.notes {
            board.gap(8.0 * scale);
            if self.warn {
                board.notice(note);
            } else {
                let color = board.muted();
                board.text(Font::Regular, 13.5 * scale, color, Align::Left, 0.0, note);
            }
        }
        board
    }

    fn steps(&self, scale: f32, width: f32, colors: TextColors) -> Board {
        let mut board = Board::new(scale, width, colors);
        board.label(self.text.label_get_connected);
        board.gap(10.0 * scale);
        for (i, (title, note)) in self.text.steps().iter().enumerate() {
            if i > 0 {
                board.gap(12.0 * scale);
            }
            board.step(i, title, note);
        }
        board
    }

    fn others(&self, scale: f32, width: f32, colors: TextColors) -> Board {
        let mut board = Board::new(scale, width, colors);
        board.label(self.text.no_wifi_plug_in_usb);
        for (label, text) in self.text.other_paths() {
            board.gap(9.0 * scale);
            board.row(label, text, 54.0 * scale);
        }
        board
    }

    /// The camera the picture goes to, for the bottom of the help.
    fn foot(&self, scale: f32, width: f32, colors: TextColors) -> Board {
        let mut board = Board::new(scale, width, colors);
        if let Some(device) = &self.device {
            let color = board.muted();
            board.text(Font::Regular, 11.5 * scale, color, Align::Left, 0.0, device);
        }
        board
    }

    /// The one line about the other way in.
    fn hint(&self, scale: f32, width: f32, (color, alpha): (u32, f32)) -> Board {
        let mut board = Board::new(scale, width, TextColors::DARK);
        if self.other {
            let text = self.text.no_wifi_plug_in_usb;
            let paint = (color, alpha);
            board.text(Font::Bold, 14.0 * scale, paint, Align::Center, 0.0, text);
        }
        board
    }

    fn stack(scale: f32, width: f32, colors: TextColors, parts: Vec<Board>) -> Board {
        let mut column = Board::new(scale, width, colors);
        for part in parts.into_iter().filter(|p| p.height() > 0.0) {
            if column.height() > 0.0 {
                column.gap(16.0 * scale);
            }
            column.append(part);
        }
        column
    }

    /// What broke and what to do about it, in one column. A window too small for both keeps what broke,
    /// and one line about the cable if that is the only way in.
    /// Without a code the cable is the only way in, so it does not wait for the help.
    fn column(&self, s: f32, size: (f32, f32), colors: TextColors, code: bool) -> Board {
        let (width, room) = size;
        let make = |k: f32, all: bool| {
            let mut parts: Vec<Board> = self.fault.iter().map(|f| f.board(k, width)).collect();
            if all || self.fault.is_none() {
                parts.push(self.message(k, width, colors));
                if self.other && !code {
                    parts.push(self.others(k, width, colors));
                }
            } else if !code {
                parts.push(self.hint(k, width, (colors.title, 1.0)));
            }
            Self::stack(k, width, colors, parts)
        };
        let all = make(s * 0.75, true).height() <= room;
        Board::fitted(s, room, |k| make(k, all))
    }

    /// The help in place of the code, for a window too small to show both.
    pub(super) fn page(&self, stage: &Stage, skin: &Skin, top: f32) -> Places {
        let (w, s) = (stage.w, stage.scale);
        let colors = TextColors::on(skin.lid, skin.text);
        let lid = Pose::idle(stage, self.mood, true).lid();
        let mut places = Places::default();
        let margin = 16.0 * s;
        let y = top + 6.0 * s;
        let room = stage.edge(lid, margin) - 8.0 * s - y;
        let rest = |k: f32, width: f32| {
            let mut foot = self.foot(k, width, colors);
            let color = foot.muted();
            let line = self.text.encrypted_connection;
            foot.text(Font::Regular, 11.5 * k, color, Align::Left, 0.0, line);
            Self::stack(k, width, colors, vec![self.others(k, width, colors), foot])
        };
        let tall = (w - 2.0 * margin).min(420.0 * s);
        let one = |k: f32| {
            let parts = vec![self.steps(k, tall, colors), rest(k, tall)];
            Self::stack(k, tall, colors, parts)
        };
        // Two columns where one does not fit, also in a tall window that is very low.
        if Shape::of(stage) == Shape::Side || one(0.75 * s).height() > room {
            let width = (w - 3.0 * margin) / 2.0;
            let left = Board::fitted(s, room, |k| self.steps(k, width, colors));
            places.put(margin, y, left);
            let right = Board::fitted(s, room, |k| rest(k, width));
            places.put(2.0 * margin + width, y, right);
        } else {
            let column = Board::fitted(1.2 * s, room, one);
            let y = y + ((room - column.height()) / 3.0).max(0.0);
            places.put((w - tall) / 2.0, y, column);
        }
        places
    }

    /// The code, the line under it, and what broke if something did. `help` is how much of the help
    /// is there, which in a wide window stands on both sides of the code.
    pub(super) fn start(
        &self,
        stage: &Stage,
        skin: &Skin,
        qr: Option<&Qr>,
        top: f32,
        notice: f32,
        help: f32,
    ) -> Places {
        let (w, h, s) = (stage.w, stage.h, stage.scale);
        let lid = Pose::idle(stage, self.mood, false).lid();
        let line = (h * 0.062).clamp(15.0 * s, 28.0 * s);
        let colors = TextColors::on(skin.lid, skin.text);
        let mut places = Places::default();
        let fitted = |side: f32| qr.map_or(0.0, |qr| qr.fitted(side) as f32);
        let code = |x: f32, y: f32, side: f32| qr.map(|_| Rect::new(x, y, side, side));
        // Without a code the cable has a board of its own.
        let line_shows = f32::from(u8::from(qr.is_some()));
        match Shape::of(stage) {
            Shape::Wide => {
                let u = (w / 960.0).min(h / 540.0).clamp(0.75 * s, 1.6 * s);
                let high = mix(12.0 * u, top, notice);
                let hint = self.hint(u, 300.0 * u, (skin.text, line_shows * (1.0 - help)));
                let end = lid - 2.0 * line;
                // The quiet zone of the code is the gap above the line.
                let room = end - high - hint.height();
                let side = fitted(room.min(0.36 * w));
                let y = high + (room - side) / 2.0;
                places.code = code((w - side) / 2.0, y, side);
                places.put((w - 300.0 * u) / 2.0, y + side, hint);
                let margin = 24.0 * u;
                let width = (w / 2.0 - side / 2.0 - margin - 12.0 * u).min(330.0 * u);
                let y = top.max(high) + 12.0 * s;
                let room = stage.edge(lid, margin) - 12.0 * s - y;
                let more = help > 0.0;
                // Both columns come from the edge of the window that they stand at.
                let away = (1.0 - help) * (width + margin);
                let left = Board::fitted(u, room, |k| {
                    let mut parts = vec![self.message(k, width, colors)];
                    if more {
                        parts.push(self.steps(k, width, colors));
                    }
                    Self::stack(k, width, colors, parts)
                });
                let still = !self.plain;
                places.put(margin - if still { 0.0 } else { away }, y, left);
                // Without a code the cable is the only way in, so it does not wait for the help.
                let others = more || self.other && qr.is_none();
                let still = self.fault.is_some() || !more || self.other && qr.is_none();
                let right = Board::fitted(u, room, |k| {
                    let mut parts: Vec<Board> =
                        self.fault.iter().map(|f| f.board(k, width)).collect();
                    if others {
                        parts.push(self.others(k, width, colors));
                    }
                    Self::stack(k, width, colors, parts)
                });
                let x = w - margin - width + if still { 0.0 } else { away };
                places.put(x, y, right);
            }
            Shape::Side => {
                let alone = self.alone() && qr.is_some();
                if alone {
                    let paint = (skin.socket_text, 1.0 - help - notice);
                    let room = h - stage.edge(lid, 0.3 * w + 8.0 * s) - 14.0 * s;
                    let hint = Board::fitted(s, room, |k| self.hint(k, 0.3 * w, paint));
                    let side = fitted((lid - 2.0 * line - 6.0 * s).min(0.6 * w));
                    places.code = code((w - side) / 2.0, 6.0 * s, side);
                    // Under the code there is no room to spare, but there is beside the eye.
                    let y = h - hint.height() - 12.0 * s;
                    if notice < 1.0 {
                        places.put(8.0 * s, y, hint);
                    }
                    return places;
                }
                let x = 0.27 * w;
                let room = (stage.edge(lid, 0.06 * w) - 16.0 * s).min(0.48 * w);
                let side = fitted(room);
                places.code = code(x - side / 2.0, 8.0 * s, side);
                let left = if qr.is_some() { 0.525 * w } else { 14.0 * s };
                let width = w - left - 14.0 * s;
                let room = stage.edge(lid, 0.93 * w) - 8.0 * s - top;
                let column = self.column(s, (width, room), colors, qr.is_some());
                places.put(left, top + 4.0 * s, column);
            }
            Shape::Tall => {
                let alone = self.alone();
                let (wide, high) = if alone { (0.86, 0.6) } else { (0.7, 0.4) };
                let width = (w - 40.0 * s).min(420.0 * s);
                let x = (w - width) / 2.0;
                let hint = self.hint(s, width, (skin.text, line_shows));
                // The big line bends up towards its ends.
                let ends = stage.edge(lid, (0.5 * w - 7.0 * line).max(0.07 * w)) - 2.0 * line;
                let most = (ends - top - hint.height() - 8.0 * s).min(high * h);
                let side = fitted((wide * w).min(most).min(460.0 * s));
                let below = side + hint.height();
                let y = if alone {
                    top + ((ends - top - below) / 2.0).max(0.0)
                } else {
                    top
                };
                places.code = code((w - side) / 2.0, y, side);
                places.put(x, y + side, hint);
                let y = y + below + 6.0 * s;
                let room = ends.min(stage.edge(lid, x) - 6.0 * s) - y;
                let column = self.column(s, (width, room), colors, qr.is_some());
                let y = y + ((room - column.height()) / 2.0).max(0.0);
                places.put(x, y, column);
            }
        }
        places
    }

    /// Draws the screen, moved up by `lift`, which is negative while the lid leaves. The notice comes
    /// with how much of it is there, 0 to 1, and so does the help.
    #[allow(
        clippy::too_many_arguments,
        reason = "the lid, the notice and the help each move on their own"
    )]
    pub(super) fn draw(
        &self,
        c: &mut Canvas,
        stage: &Stage,
        skin: &Skin,
        lift: f32,
        qr: Option<&Qr>,
        notice: Option<(&BannerView, Option<BannerHit>, f32)>,
        help: f32,
    ) -> BannerLayout {
        let (w, h, s) = (stage.w, stage.h, stage.scale);
        let shape = Shape::of(stage);
        let there = notice.map_or(0.0, |(.., there)| there);
        let mut top = 46.0 * s;
        let mut layout = BannerLayout::default();
        if let Some((view, hovered, _)) = notice {
            // Beside the code there is no room for it but over the eye.
            let (side, y) = match shape {
                Shape::Side => (12.0 * s, h - 42.0 * s - lift),
                _ if w >= 900.0 * s => (220.0 * s, 8.0 * s + lift),
                _ => (12.0 * s, 50.0 * s + lift),
            };
            // It comes from the nearest edge of the window, and the rest makes room as it does.
            let edge = if shape == Shape::Side { h } else { -44.0 * s };
            let at = mix(edge, y, there);
            layout = draw_banner(c, at, side, w - side, s, view, hovered);
            if shape != Shape::Side {
                top = mix(top, y - lift + 44.0 * s, there);
            }
        }
        let below = TextColors::on(skin.socket, skin.socket_text);
        if self.mood == Mood::Wait {
            let lid = Pose::idle(stage, self.mood, false).lid();
            let line = (h * 0.062).clamp(15.0 * s, 28.0 * s);
            let colors = TextColors::on(skin.lid, skin.text);
            self.wait(c, stage, lid - 2.0 * line, colors, lift);
            return layout;
        }
        if shape == Shape::Wide {
            self.start(stage, skin, qr, top, there, help)
                .draw(c, qr, skin, 0.0, lift);
            if help > 0.0 {
                let u = (w / 960.0).min(h / 540.0).clamp(0.75 * s, 1.6 * s);
                self.corners(c, stage, u, below, lift - (1.0 - help) * 60.0 * u);
            }
            return layout;
        }
        // One of the two pages, or both on their way.
        if help < 1.0 {
            self.start(stage, skin, qr, top, there, 0.0)
                .draw(c, qr, skin, -help * w, lift);
        }
        if help > 0.0 {
            self.page(stage, skin, top)
                .draw(c, None, skin, (1.0 - help) * w, lift);
        }
        layout
    }

    /// Under the big word: what is going on, and what broke if something did.
    fn wait(&self, c: &mut Canvas, stage: &Stage, end: f32, colors: TextColors, lift: f32) {
        let (w, h, s) = (stage.w, stage.h, stage.scale);
        let u = (w / 960.0).min(h / 540.0).clamp(0.8 * s, 1.5 * s);
        let width = (w - 28.0 * s).min(520.0 * u);
        let y = (Self::WORD + 0.035) * h;
        let words = Board::fitted(u, end - y, |k| {
            let mut board = Board::new(k, width, colors);
            let (title, muted) = (board.title(), board.muted());
            if !self.title.is_empty() {
                board.text(Font::Bold, 17.0 * k, title, Align::Center, 0.0, &self.title);
            }
            for note in &self.notes {
                board.text(Font::Regular, 14.0 * k, muted, Align::Center, 0.0, note);
            }
            board
        });
        words.draw(c, (w - width) / 2.0, y + lift);
        let Some(fault) = &self.fault else {
            return;
        };
        if Shape::of(stage) == Shape::Wide {
            let (width, room) = (290.0 * u, 0.2 * h);
            let (x, y) = (w - width - 24.0 * u, h - room - 12.0 * s);
            Board::fitted(u, room, |k| fault.board(k, width)).draw(c, x, y);
        } else {
            let board = Board::fitted(s, 0.13 * h, |k| fault.board(k, width));
            board.draw(c, (w - width) / 2.0, h - board.height() - 6.0 * s);
        }
    }

    /// The camera at the bottom left, the promise of encryption at the bottom right.
    fn corners(&self, c: &mut Canvas, stage: &Stage, u: f32, colors: TextColors, lift: f32) {
        let (w, h) = (stage.w, stage.h);
        let foot = self.foot(u, 0.31 * w, colors);
        // The socket stays where it is, so what is written on it leaves downwards.
        let y = h - lift - 16.0 * u;
        foot.draw(c, 24.0 * u, y - foot.height());
        let font = &draw::fonts().regular;
        let size = 11.5 * u;
        let text = self.text.encrypted_connection;
        let x = w - 24.0 * u - draw::measure(font, size, text);
        c.text(font, size, x, y - 0.3 * size, colors.muted, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n;
    use crate::window::Palette;

    impl Places {
        /// What takes up room, and all the words without their spaces, so that wrapping changes nothing.
        fn read(&self) -> (Vec<Rect>, String) {
            let mut rects: Vec<Rect> = self
                .code
                .iter()
                .map(|r| Rect::new(r.x, r.y, r.w, r.h))
                .collect();
            let mut words = String::new();
            for (x, y, board) in &self.boards {
                let mut ends = Vec::new();
                for op in &board.ops {
                    match op {
                        Op::Text { color, .. } if color.1 <= 0.0 => {}
                        Op::Text {
                            font,
                            size,
                            x,
                            tracking,
                            text,
                            ..
                        } => {
                            words.extend(text.chars().filter(|c| !c.is_whitespace()));
                            ends.push((*x, x + font.measure(*size, *tracking, text)));
                        }
                        Op::Rect { x, w, .. } => ends.push((*x, x + w)),
                        Op::Disc { x, r, .. } => ends.push((x - r, x + r)),
                    }
                }
                if let Some(left) = ends.iter().map(|e| e.0).min_by(f32::total_cmp) {
                    let right = ends.iter().map(|e| e.1).fold(left, f32::max);
                    rects.push(Rect::new(x + left, *y, right - left, board.height()));
                }
            }
            (rects, words)
        }
    }

    #[test]
    fn the_code_stands_alone_until_somebody_asks_for_help() {
        // As long as a real link, whose fine modules let the code grow to its full size.
        let qr = Qr::new(&format!("https://192.0.2.20:8443/#{}", "A".repeat(150))).unwrap();
        let skin = Skin::new(&Palette::akuku(false));
        let sizes = [
            (960.0, 540.0),
            (1920.0, 1080.0),
            (806.0, 688.0),
            (917.0, 1032.0),
            (700.0, 620.0),
            (480.0, 360.0),
            (360.0, 600.0),
            (320.0, 240.0),
            (320.0, 280.0),
            (760.0, 300.0),
        ];
        for text in [&i18n::EN, &i18n::PL, &i18n::ES, &i18n::JA] {
            for (w, h) in sizes {
                let stage = Stage::new(w, h, 1.0, 16.0 / 9.0, 0.0);
                let wide = Shape::of(&stage) == Shape::Wide;
                let bare = |s: &str| s.split_whitespace().collect::<String>();
                let idle = Idle {
                    plain: true,
                    other: true,
                    device: Some("Akuku · /dev/video10".into()),
                    ..Idle::new(text)
                };
                // The header takes the first 46 pixels, except under the code in a small window.
                let check = |places: &Places, help: bool, what: &str| {
                    let what = format!("{what} at {w}x{h}: {}", text.help);
                    let (rects, words) = places.read();
                    let lid = Pose::idle(&stage, Mood::Scan, help && !wide).lid();
                    for (i, r) in rects.iter().enumerate() {
                        assert!(r.x >= 0.0 && r.right() <= w, "{what}: {r:?} in the window");
                        let on_lid = [r.x, r.right()]
                            .iter()
                            .all(|&x| r.bottom() <= stage.edge(lid, x) + 1.0);
                        let below = [r.x, r.right()].iter().all(|&x| r.y > stage.edge(lid, x))
                            && r.bottom() <= h;
                        assert!(on_lid || below, "{what}: {r:?} crosses the lid {lid}");
                        for other in &rects[i + 1..] {
                            let apart = r.right() <= other.x
                                || other.right() <= r.x
                                || r.bottom() <= other.y + 1.0
                                || other.bottom() <= r.y + 1.0;
                            assert!(apart, "{what}: {r:?} runs into {other:?}");
                        }
                    }
                    words
                };
                let mut lost = Idle {
                    title: text.idle_connect_phone.into(),
                    other: true,
                    ..Idle::new(text)
                };
                let start = lost.start(&stage, &skin, None, 46.0, 0.0, 0.0);
                let words = check(&start, false, "no code");
                for (_, hint) in text.other_paths() {
                    assert!(words.contains(&bare(hint)), "{hint} at {w}x{h}");
                }
                lost.fault = Some(Fault::new(
                    text.no_system_camera_short,
                    text.reinstall_restore_camera,
                ));
                let start = lost.start(&stage, &skin, None, 46.0, 0.0, 0.0);
                let words = check(&start, false, "no code and no camera").to_lowercase();
                let cable = bare(text.no_wifi_plug_in_usb).to_lowercase();
                assert!(words.contains(&cable), "the cable at {w}x{h}: {words}");
                for notice in [0.0, 1.0] {
                    let top = 46.0 + notice * if w >= 900.0 { 6.0 } else { 48.0 };
                    let start = idle.start(&stage, &skin, Some(&qr), top, notice, 0.0);
                    assert!(start.code.is_some());
                    let words = check(&start, false, "start");
                    let hint = bare(text.no_wifi_plug_in_usb);
                    // The notice takes the place of the line in a small window.
                    if notice == 0.0 || Shape::of(&stage) != Shape::Side {
                        assert_eq!(words, hint, "one short line beside the code at {w}x{h}");
                    }

                    let help = if wide {
                        idle.start(&stage, &skin, Some(&qr), top, notice, 1.0)
                    } else {
                        idle.page(&stage, &skin, top)
                    };
                    assert_eq!(help.code.is_some(), wide, "{w}x{h}");
                    let words = check(&help, true, "help");
                    let steps = text.steps();
                    let paths = text.other_paths();
                    let all = steps.iter().chain(&paths).flat_map(|(a, b)| [*a, *b]);
                    for hint in all {
                        assert!(words.contains(&bare(hint)), "{hint} at {w}x{h}");
                    }
                }
            }
        }
    }
}
