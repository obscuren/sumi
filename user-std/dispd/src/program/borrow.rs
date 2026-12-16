//! Borrowing the whole screen (spec §9, plan 7c Task 7): a part of the program (see
//! `main.rs`), moved out of `program.rs` as it was (ruling K25).

use super::*;

impl Display {
    /// `BORROW` from the screen connection `conn`, with `handles` (its quota), which are
    /// closed: the reply.
    pub(super) fn borrow(
        &mut self,
        conn: u64,
        header: &Header,
        msg: &[u8],
        handles: &[Handle],
    ) -> Reply {
        let status = match handles {
            [quota] => match self.start_borrow(conn, header, msg, *quota) {
                Ok(reply) => {
                    close(handles);
                    return reply;
                }
                Err(status) => status,
            },
            _ => BAD_MESSAGE,
        };
        close(handles);
        Reply::status(header, status)
    }

    /// Makes the borrow's buffers (charged through `quota`) and channels, watches the
    /// channels and starts the borrow: the reply, with the program's handles.
    fn start_borrow(
        &mut self,
        conn: u64,
        header: &Header,
        msg: &[u8],
        quota: Handle,
    ) -> Result<Reply, Status> {
        let req = screen::Borrow::decode(msg)?;
        let (n, geometry) = self.state.plan_borrow(conn, &req)?;
        let bpp: u64 = if req.format == FORMAT_8 { 1 } else { 4 };
        let bytes = u64::from(geometry.width) * u64::from(geometry.height) * bpp;
        // Everything made so far, closed on a failure.
        let mut made: Vec<Handle> = Vec::new();
        let result = (|| {
            let mut make = |r: Result<Handle, Error>| {
                let h = r.map_err(from_error)?;
                made.push(h);
                Ok::<Handle, Status>(h)
            };
            let a = make(vmo_create_charged(quota, bytes))?;
            let b = make(vmo_create_charged(quota, bytes))?;
            let give = rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER;
            let a_theirs = make(handle_duplicate(a, give))?;
            let b_theirs = make(handle_duplicate(b, give))?;
            let (control, control_theirs) = channel_create().map_err(from_error)?;
            made.extend([control, control_theirs]);
            let (input, input_theirs) = channel_create().map_err(from_error)?;
            made.extend([input, input_theirs]);
            Ok::<_, Status>((
                a,
                b,
                a_theirs,
                b_theirs,
                control,
                control_theirs,
                input,
                input_theirs,
            ))
        })();
        let (a, b, a_theirs, b_theirs, control, control_theirs, input, input_theirs) = match result
        {
            Ok(h) => h,
            Err(status) => {
                close(&made);
                return Err(status);
            }
        };
        let ids = BorrowIds {
            control: BORROW_KEYS + 2 * self.borrow_seq,
            input: BORROW_KEYS + 2 * self.borrow_seq + 1,
        };
        let borrowed = Borrowed {
            width: geometry.width,
            height: geometry.height,
            stride: geometry.width,
            scale_x: geometry.scale_x,
            scale_y: geometry.scale_y,
        };
        let mut out = vec![0u8; 64];
        let encoded = borrowed
            .encode(&mut out)
            .and_then(|len| set_txid(&mut out, header.txid).map(|()| len));
        let watched = wait_async(
            control,
            SIG_READABLE | SIG_PEER_CLOSED,
            self.port,
            ids.control,
        )
        .and_then(|()| wait_async(input, SIG_PEER_CLOSED, self.port, ids.input))
        .map_err(from_error);
        let len = match encoded.and_then(|len| watched.map(|()| len)) {
            Ok(len) => len,
            Err(status) => {
                close(&made);
                return Err(status);
            }
        };
        out.truncate(len);
        self.borrow_seq += 1;
        self.borrows.insert(
            ids.control,
            BorrowIo {
                screen: n,
                control,
                input,
                buffers: [a, b],
                format: req.format,
                geometry,
                palette: Box::new(copy::default_palette(self.format)),
                read_failed: false,
                deferred: false,
            },
        );
        self.state.start_borrow(n, ids, geometry);
        Ok(Reply {
            bytes: out,
            handles: vec![a_theirs, b_theirs, input_theirs, control_theirs],
        })
    }

    /// Resume each held one-shot once. A fresh packet is possible only
    /// after control reads a bounded batch and rearms the channel.
    pub(super) fn resume_controls(&mut self) {
        while let Some(key) = self
            .borrows
            .iter_mut()
            .find_map(|(&k, b)| std::mem::take(&mut b.deferred).then_some(k))
        {
            self.control(key);
        }
    }

    /// The control channel of the borrow `key` is readable or closed: `PRESENT` and
    /// `SET_PALETTE` are taken; a closed channel ends the borrow (D11).
    pub(super) fn control(&mut self, key: u64) {
        let Some(borrow) = self.borrows.get_mut(&key) else {
            return;
        };
        let control = borrow.control;
        if self.output.busy() {
            // Leave PRESENTs in the bounded kernel queue. Reading and
            // rearming while act() is blocked would accumulate unbounded
            // Presented obligations across consecutive port drains.
            if peer_closed(control) {
                self.channel_closed(key);
            } else {
                borrow.deferred = true;
            }
            return;
        }
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut closed = false;
        for _ in 0..READS_PER_WAKE {
            let mut info = MsgInfo::default();
            match channel_read(control, &mut self.buf, &mut handles, &mut info) {
                Ok(()) => {
                    close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
                    let msg = &self.buf[..(info.bytes as usize).min(self.buf.len())];
                    let Ok(header) = Header::decode(msg) else {
                        continue;
                    };
                    match header.ordinal {
                        PRESENT => {
                            if let Ok(p) = Present::decode(msg) {
                                self.state.present(key, p.buffer, &p.rects);
                            }
                        }
                        SET_PALETTE => {
                            if let Ok(p) = SetPalette::decode(msg)
                                && let Some(b) = self.borrows.get_mut(&key)
                            {
                                *b.palette = copy::palette(self.format, &p.rgb);
                            }
                        }
                        _ => {}
                    }
                }
                Err(Error::ShouldWait) => break,
                Err(_) => {
                    closed = true;
                    break;
                }
            }
        }
        if !closed && wait_async(control, SIG_READABLE | SIG_PEER_CLOSED, self.port, key).is_err() {
            closed = true;
        }
        if closed {
            self.channel_closed(key);
        }
    }

    /// A channel of the borrow whose control channel is `control` closed: the borrow ends
    /// (D11). One the state no longer has is let go of here.
    pub(super) fn channel_closed(&mut self, control: u64) {
        if !self.state.borrow_closed(control) && self.borrows.remove(&control).is_some() {
            self.outbox.forget(control);
            self.outbox.forget(control + 1);
        }
    }

    /// `TAKE_BACK` from the screen connection `conn`: the job that borrowed ended, or left
    /// the front (another job was set in front, or none). When it was the program ending, its
    /// channels have closed by now too (the console heard of the job's end through another of
    /// its handles closing): the borrow ends for that reason, as it would have without the
    /// console's word (D11), and is logged so. Otherwise the console ended it.
    pub(super) fn console_ends_borrow(&mut self, conn: u64) {
        let n = self.state.screen_of(conn);
        let closed = self
            .borrows
            .iter()
            .find(|(_, b)| Some(b.screen) == n)
            .filter(|(_, b)| peer_closed(b.control) || peer_closed(b.input))
            .map(|(&key, _)| key);
        match closed {
            Some(control) => self.channel_closed(control),
            None => self.state.screen_ends_borrow(conn),
        }
    }

    /// Copies the rectangles `rects` (inside the picture) of buffer `buffer` of the borrow
    /// `key` to the framebuffer, scaled: each read with `vmo_read` (a copy of what the
    /// program wrote, never its live memory) a few rows at a time.
    pub(super) fn present(&mut self, key: u64, buffer: u8, rects: &[screen::Rect]) {
        let Some(b) = self.borrows.get_mut(&key) else {
            return;
        };
        let Some(&vmo) = b.buffers.get(usize::from(buffer)) else {
            return;
        };
        let bpp = b.bytes_per_pixel();
        let g = b.geometry;
        let stride = g.width as usize;
        let row_bytes = stride * bpp;
        let rows_at_once = (PRESENT_READ / row_bytes.max(1)).max(1);
        let words = (rows_at_once * row_bytes).div_ceil(4);
        if self.scratch.len() < words {
            self.scratch.resize(words, 0);
        }
        let (fb_stride, fb_height) = (self.info.stride as usize, self.info.height as usize);
        for r in rects {
            let mut done = 0u32;
            while done < r.h {
                let h = (r.h - done).min(rows_at_once as u32);
                let part = screen::Rect {
                    x: r.x,
                    y: r.y + done,
                    w: r.w,
                    h,
                };
                done += h;
                // From the start of the part's first row to the end of the part.
                let len = ((h as usize - 1) * stride + (r.x + r.w) as usize) * bpp;
                let offset = (part.y as usize * stride * bpp) as u64;
                // SAFETY: `scratch` holds `words · 4` ≥ `len` initialised bytes, which a `u8`
                // view may alias (any byte is a valid `u8`, and `u8` needs no alignment); the
                // view ends before `scratch` is used as `u32`s below.
                let bytes = unsafe {
                    std::slice::from_raw_parts_mut(self.scratch.as_mut_ptr().cast::<u8>(), len)
                };
                if let Err(e) = vmo_read(vmo, offset, bytes) {
                    if !b.read_failed {
                        b.read_failed = true;
                        let n = b.screen;
                        let _ = debug_format(
                            self.log,
                            format_args!("borrow on {n}: cannot read its buffer: {e:?}"),
                        );
                    }
                    return;
                }
                let rows = if b.format == FORMAT_8 {
                    // SAFETY: as above: `len` initialised bytes of `scratch`, read-only now.
                    let bytes = unsafe {
                        std::slice::from_raw_parts(self.scratch.as_ptr().cast::<u8>(), len)
                    };
                    copy::Rows::Indexed(bytes, &b.palette)
                } else {
                    copy::Rows::Direct(&self.scratch[..len / 4])
                };
                if !copy::present_rect(self.fb, fb_stride, fb_height, rows, stride, part, &g) {
                    return;
                }
                self.output.damage(screen::Rect {
                    x: g.x + part.x * g.scale_x,
                    y: g.y + part.y * g.scale_y,
                    w: part.w * g.scale_x,
                    h: part.h * g.scale_y,
                });
            }
        }
    }

    /// Fills the whole framebuffer with `ANSI[0]`: the bars around a borrowed picture.
    pub(super) fn bars(&mut self) {
        let c = pixel(self.format, ANSI[0]);
        self.output.full();
        self.fb.fill(c);
    }
}

/// Whether the channel `h`'s peer has closed (looked at now, without waiting).
fn peer_closed(h: Handle) -> bool {
    wait_one(h, SIG_PEER_CLOSED, 0).is_ok_and(|seen| seen & SIG_PEER_CLOSED != 0)
}
