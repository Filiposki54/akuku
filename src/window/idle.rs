//! The window without a picture: the lid is shut, and what to do next is written on it. Under it the
//! eye looks for the phone.

use super::eyelid::{Pose, Shape, Skin, Stage, mix};
use super::{
    Align, BannerHit, BannerLayout, Board, Font, INK, Mark, Op, Qr, RED, SOFT, TextColors, WHITE,
    draw_banner,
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

/// How much a small window still has room for.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Detail {
    Least,
    Foot,
    Full,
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
    /// Draw the three numbered steps instead of the title.
    pub(super) steps: bool,
    /// Offer USB and iPhone next to the Wi-Fi code.
    pub(super) other: bool,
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
            steps: false,
            other: false,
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

    /// What to do, or what the app sees.
    fn message(&self, scale: f32, width: f32, colors: TextColors) -> Board {
        let mut board = Board::new(scale, width, colors);
        let t = self.text;
        if !self.statuses.is_empty() {
            // A failure the app really sees: what still works, and what broke.
            board.label(t.label_status);
            for status in &self.statuses {
                board.gap(12.0 * scale);
                board.status(status.mark, &status.text);
            }
            board.gap(6.0 * scale);
        } else if self.steps {
            board.label(t.label_get_connected);
            board.gap(10.0 * scale);
            for (i, (title, note)) in t.steps().iter().enumerate() {
                if i > 0 {
                    board.gap(12.0 * scale);
                }
                board.step(i, title, note);
            }
        } else {
            let color = board.title();
            board.text(
                Font::Bold,
                20.0 * scale,
                color,
                Align::Left,
                0.0,
                &self.title,
            );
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

    fn others(&self, scale: f32, width: f32, colors: TextColors) -> Board {
        let mut board = Board::new(scale, width, colors);
        board.label(self.text.no_wifi_plug_in_usb);
        for (label, text) in self.text.other_paths() {
            board.gap(9.0 * scale);
            board.row(label, text, 54.0 * scale);
        }
        board
    }

    fn foot(&self, scale: f32, width: f32, colors: TextColors) -> Board {
        let mut board = Board::new(scale, width, colors);
        if let Some(device) = &self.device {
            let color = board.muted();
            board.text(Font::Regular, 11.5 * scale, color, Align::Left, 0.0, device);
        }
        board
    }

    /// Everything in one column, for a window too small for two.
    fn column(&self, scale: f32, width: f32, colors: TextColors, detail: Detail) -> Board {
        let mut parts = Vec::new();
        if let Some(fault) = &self.fault {
            parts.push(fault.board(scale, width));
        }
        if self.fault.is_none() || detail > Detail::Least {
            parts.push(self.message(scale, width, colors));
        }
        if self.other && detail == Detail::Full {
            parts.push(self.others(scale, width, colors));
        }
        if detail >= Detail::Foot {
            parts.push(self.foot(scale, width, colors));
        }
        let mut column = Board::new(scale, width, colors);
        for (i, part) in parts.into_iter().enumerate() {
            if i > 0 {
                column.gap(16.0 * scale);
            }
            column.append(part);
        }
        column
    }

    /// The richest column that stays readable in `room`.
    fn fitted_column(&self, scale: f32, width: f32, room: f32, colors: TextColors) -> Board {
        for detail in [Detail::Full, Detail::Foot] {
            if self.column(scale * 0.75, width, colors, detail).height() <= room {
                return Board::fitted(scale, room, |k| self.column(k, width, colors, detail));
            }
        }
        Board::fitted(scale, room, |k| {
            self.column(k, width, colors, Detail::Least)
        })
    }

    /// Draws the screen, moved up by `lift`, which is negative while the lid leaves. The notice comes
    /// with how much of it is there, 0 to 1.
    pub(super) fn draw(
        &self,
        c: &mut Canvas,
        stage: &Stage,
        skin: &Skin,
        lift: f32,
        qr: Option<&Qr>,
        notice: Option<(&BannerView, Option<BannerHit>, f32)>,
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
        let lid = Pose::idle(stage, self.mood).lid();
        let line = (h * 0.062).clamp(15.0 * s, 28.0 * s);
        let colors = TextColors::on(skin.lid, skin.text);
        let below = TextColors::on(skin.socket, skin.socket_text);
        if self.mood == Mood::Wait {
            self.wait(c, stage, lid - 2.0 * line, colors, below, lift);
            return layout;
        }
        match shape {
            Shape::Wide => {
                let u = (w / 960.0).min(h / 540.0).clamp(0.75 * s, 1.6 * s);
                let high = mix(34.0 * u, top, there);
                let room = lid - 2.0 * line - high;
                let side = qr.map_or(0.0, |qr| qr.fitted(room.min(0.36 * w)) as f32);
                if let Some(qr) = qr {
                    let y = high + (room - side) / 2.0;
                    qr.draw(c, (w - side) / 2.0, y + lift, side, skin);
                }
                let margin = 24.0 * u;
                let width = (w / 2.0 - side / 2.0 - margin - 12.0 * u).min(330.0 * u);
                let y = top.max(high) + 12.0 * s;
                let room = stage.edge(lid, margin) - 12.0 * s - y;
                let left = Board::fitted(u, room, |k| self.message(k, width, colors));
                left.draw(c, margin, y + lift);
                let right = match &self.fault {
                    Some(fault) => Some(Board::fitted(u, room, |k| fault.board(k, width))),
                    None if self.other => {
                        Some(Board::fitted(u, room, |k| self.others(k, width, colors)))
                    }
                    None => None,
                };
                if let Some(right) = right {
                    right.draw(c, w - margin - width, y + lift);
                }
                self.corners(c, stage, u, 0.62 * w / 2.0, below, lift);
            }
            Shape::Side => {
                let x = 0.27 * w;
                let room = (stage.edge(lid, 0.06 * w) - 16.0 * s).min(0.48 * w);
                if let Some(qr) = qr {
                    let side = qr.fitted(room) as f32;
                    qr.draw(c, x - side / 2.0, 8.0 * s + lift, side, skin);
                }
                let left = if qr.is_some() { 0.525 * w } else { 14.0 * s };
                let width = w - left - 14.0 * s;
                let room = stage.edge(lid, 0.93 * w) - 8.0 * s - top;
                self.fitted_column(s, width, room, colors)
                    .draw(c, left, top + 4.0 * s + lift);
            }
            Shape::Tall => {
                let side = qr.map_or(0.0, |qr| {
                    qr.fitted((0.7 * w).min(0.4 * h).min(420.0 * s)) as f32
                });
                if let Some(qr) = qr {
                    qr.draw(c, (w - side) / 2.0, top + lift, side, skin);
                }
                let width = (w - 40.0 * s).min(420.0 * s);
                let x = (w - width) / 2.0;
                let y = top + side + 6.0 * s;
                // The big line bends up towards its ends.
                let ends = stage.edge(lid, (0.5 * w - 7.0 * line).max(0.07 * w));
                let room = (ends - 2.0 * line).min(stage.edge(lid, x) - 6.0 * s) - y;
                let column = self.fitted_column(s, width, room, colors);
                column.draw(c, x, y + ((room - column.height()) / 2.0).max(0.0) + lift);
            }
        }
        layout
    }

    /// Under the big word: what is going on, and what broke if something did.
    fn wait(
        &self,
        c: &mut Canvas,
        stage: &Stage,
        end: f32,
        colors: TextColors,
        below: TextColors,
        lift: f32,
    ) {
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
        if Shape::of(stage) == Shape::Wide {
            if let Some(fault) = &self.fault {
                let width = 290.0 * u;
                let room = 0.2 * h;
                Board::fitted(u, room, |k| fault.board(k, width)).draw(
                    c,
                    w - width - 24.0 * u,
                    h - room - 12.0 * s,
                );
            }
            self.corners(c, stage, u, 0.62 * w / 2.0, below, lift);
            return;
        }
        let room = 0.13 * h;
        let foot = match &self.fault {
            Some(fault) => Board::fitted(s, room, |k| fault.board(k, width)),
            None => Board::fitted(s, room, |k| self.foot(k, width, below)),
        };
        foot.draw(c, (w - width) / 2.0, h - foot.height() - 6.0 * s);
    }

    /// The state and the camera at the bottom left, the promise of encryption at the bottom right.
    fn corners(
        &self,
        c: &mut Canvas,
        stage: &Stage,
        u: f32,
        width: f32,
        colors: TextColors,
        lift: f32,
    ) {
        let (w, h) = (stage.w, stage.h);
        let foot = self.foot(u, width, colors);
        // The socket stays where it is, so what is written on it fades by leaving downwards.
        let y = h - lift - 16.0 * u;
        foot.draw(c, 24.0 * u, y - foot.height());
        if self.mood == Mood::Scan {
            let font = &draw::fonts().regular;
            let size = 11.5 * u;
            let text = self.text.encrypted_connection;
            let x = w - 24.0 * u - draw::measure(font, size, text);
            c.text(font, size, x, y - 0.3 * size, colors.muted, text);
        }
    }
}
