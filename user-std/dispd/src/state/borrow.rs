//! A borrow of a screen (spec §9; plan 7c Task 7): `State`'s borrow methods, moved out of
//! `state.rs` as they were (ruling K25). See the module docs of `state`.

use super::*;

impl State {
    /// Whether screen connection `conn` may borrow the whole screen with `req`, and where
    /// its picture goes: `NOT_FOUND` if `conn` is no screen, `UNSUPPORTED` for the log screen
    /// or a picture that fits the framebuffer at no scale, `BUSY` if the screen is borrowed.
    /// A size of 0 × 0 is the framebuffer's own.
    pub fn plan_borrow(&self, conn: u64, req: &Borrow) -> Result<(u8, Geometry), Status> {
        let n = self.screen_of(conn).ok_or(NOT_FOUND)?;
        if n == LOG_SCREEN {
            return Err(UNSUPPORTED);
        }
        if self.screen(n).is_some_and(|s| s.borrow.is_some()) {
            return Err(BUSY);
        }
        let (fw, fh) = (self.config.width, self.config.full_height);
        let (width, height) = if req.width == 0 {
            (fw, fh)
        } else {
            (req.width, req.height)
        };
        let (scale_x, scale_y) =
            sumi_blit::borrow_scale(width, height, fw, fh, req.aspect == ASPECT_4_3);
        if scale_x == 0 || scale_y == 0 {
            return Err(UNSUPPORTED);
        }
        // `borrow_scale` keeps `width · scale_x ≤ fw` and `height · scale_y ≤ fh`.
        Ok((
            n,
            Geometry {
                width,
                height,
                scale_x,
                scale_y,
                x: (fw - width * scale_x) / 2,
                y: (fh - height * scale_y) / 2,
            },
        ))
    }

    /// Screen `n` is borrowed (as [`State::plan_borrow`] said it may be) through the channels
    /// `ids`. The keys held for it are released to its program; in front, the bars are drawn
    /// and the row hidden; behind, the borrower is sent `Lost` at once.
    pub fn start_borrow(&mut self, n: u8, ids: BorrowIds, geometry: Geometry) {
        let Some(i) = slot(n) else { return };
        if self.screens[i].conn.is_none() || self.screens[i].borrow.is_some() {
            return;
        }
        self.release_held(n, 0);
        let screen = &mut self.screens[i];
        screen.check = false;
        screen.check_due = false;
        screen.borrow = Some(Borrowed {
            ids,
            geometry,
            latest: None,
            owed: false,
            pending: None,
        });
        if self.config.log_frames {
            let g = geometry;
            self.out.push(Action::Log(format!(
                "borrow on {n}: {}x{} x {},{}",
                g.width, g.height, g.scale_x, g.scale_y
            )));
        }
        if n == self.front {
            self.out.push(Action::Bars);
        } else {
            self.out.push(Action::Send {
                conn: ids.control,
                event: Event::Lost,
            });
        }
    }

    /// `Present` on the control channel `control`: buffer `buffer`'s rectangles (none: the
    /// whole picture), cut to the picture. In front they are copied and `Presented` follows,
    /// at the end of the pass ([`State::take`]) and merged with the pass's other presents into
    /// one copy, so a borrower presenting at any rate costs at most one picture per pass and
    /// never delays the keys (review I1); while lost nothing is copied, and `Presented` waits
    /// for `Regained`.
    pub fn present(&mut self, control: u64, buffer: u8, rects: &[Rect]) {
        let Some(n) = self.borrowed_by(control) else {
            return;
        };
        let front = n == self.front;
        let Some(b) = slot(n).and_then(|i| self.screens[i].borrow.as_mut()) else {
            return;
        };
        if b.ids.control != control || buffer >= screen::BUFFERS {
            return;
        }
        b.latest = Some(buffer);
        if !front {
            b.owed = true;
            return;
        }
        let g = b.geometry;
        let whole = picture(&g);
        let p = b.pending.get_or_insert_with(|| Pending {
            buffer,
            rects: Vec::new(),
            answers: 0,
        });
        p.buffer = buffer;
        p.answers = p.answers.saturating_add(1);
        if p.rects == [whole] {
            return;
        }
        let new: Vec<Rect> = if rects.is_empty() {
            vec![whole]
        } else {
            rects
                .iter()
                .filter_map(|&r| clip(r, g.width, g.height))
                .collect()
        };
        for r in new {
            p.rects.push(r);
            if p.rects.len() > MAX_RECTS {
                let b = bounding_box(&p.rects);
                p.rects.clear();
                p.rects.push(b);
            }
        }
        let area: u64 = p
            .rects
            .iter()
            .map(|r| u64::from(r.w) * u64::from(r.h))
            .sum();
        if area >= u64::from(whole.w) * u64::from(whole.h) {
            p.rects = vec![whole];
        }
    }

    /// A channel of a borrow (`id`: its control or input channel) closed: the borrower ended,
    /// crashed or was killed. The borrow ends. False if no borrow has that channel.
    pub fn borrow_closed(&mut self, id: u64) -> bool {
        match self.borrowed_by(id) {
            Some(n) => self.end_borrow(n, Ended::ChannelsClosed),
            None => false,
        }
    }

    /// `TakeBack` from the screen connection `conn`: its borrow, if any, ends.
    pub fn screen_ends_borrow(&mut self, conn: u64) {
        if let Some(n) = self.screen_of(conn) {
            self.end_borrow(n, Ended::ByTheConsole);
        }
    }

    /// Ctrl+Alt+Backspace: the screen in front, if borrowed, is taken back, and its console
    /// told (it interrupts the job in front, spec §9.5).
    pub(super) fn take_back(&mut self) {
        let n = self.front;
        let conn = self.screen(n).and_then(|s| s.conn);
        if self.end_borrow(n, Ended::TakenBack)
            && let Some(conn) = conn
        {
            self.out.push(Action::Send {
                conn,
                event: Event::TakeBack,
            });
        }
    }

    /// Ends screen `n`'s borrow, if it has one (see the module docs): whether it had.
    pub(super) fn end_borrow(&mut self, n: u8, why: Ended) -> bool {
        let Some(i) = slot(n) else { return false };
        let Some(b) = self.screens[i].borrow.take() else {
            return false;
        };
        // Keys the borrower got the press of are no one's now.
        for owner in self.held.values_mut() {
            if *owner == Some(n) {
                *owner = None;
            }
        }
        if self.config.log_frames {
            self.out.push(Action::Log(format!(
                "borrow on {n} ended ({})",
                why.words()
            )));
        }
        // The admin box stays (spec §16.5): the user's check that it is `dispd`'s.
        let boxed = !self.screens[i].boxes.is_empty();
        if boxed && self.config.log_frames {
            self.out
                .push(Action::Log(format!("box still shown on {n}")));
        }
        self.out.push(Action::EndBorrow {
            control: b.ids.control,
        });
        let screen = &mut self.screens[i];
        if n == self.front
            && why != Ended::ConsoleGone
            && let Some(conn) = screen.conn
        {
            // The console's own buffer, never touched, shown whole at once; its answer to
            // `Front` is checked (ruling H6).
            screen.check = self.config.log_frames && !boxed;
            screen.check_due = false;
            let whole = Rect {
                x: 0,
                y: 0,
                w: self.config.width,
                h: self.config.height,
            };
            self.out.push(Action::Copy {
                screen: n,
                rects: vec![whole],
            });
            self.out.push(Action::Row);
            self.out.push(Action::Send {
                conn,
                event: Event::Front,
            });
        }
        true
    }
}

/// The part of `r` inside a `w` × `h` picture, if any.
fn clip(r: Rect, w: u32, h: u32) -> Option<Rect> {
    let c = sumi_blit::Rect {
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
    }
    .clip(w, h)?;
    Some(Rect {
        x: c.x,
        y: c.y,
        w: c.w,
        h: c.h,
    })
}
