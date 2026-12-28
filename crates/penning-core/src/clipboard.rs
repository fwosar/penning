//! Lets programs in gamescope paste text that was copied on the desktop.
//! Gamescope itself only passes text the other way.

use std::env;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read, pipe};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, IntoRawFd, OwnedFd};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayrs_client::object::Proxy;
use wayrs_client::protocol::WlSeat;
use wayrs_client::{Connection, EventCtx, IoMode};
use wayrs_protocols::ext_data_control_v1::{
    ExtDataControlDeviceV1, ExtDataControlManagerV1, ExtDataControlOfferV1,
    ext_data_control_device_v1, ext_data_control_offer_v1,
};
use x11rb::connection::{Connection as _, RequestConnection as _};
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The only way to give the Wayland library an existing connection.
const SOCKET_VARIABLE: &str = "WAYLAND_SOCKET";

/// Best first. The X11 names come from programs in Xwayland.
const TEXT_TYPES: [&CStr; 5] = [
    c"text/plain;charset=utf-8",
    c"UTF8_STRING",
    c"text/plain",
    c"TEXT",
    c"STRING",
];

/// The pasting program is stuck for this long if the one that copied the text
/// doesn't answer.
const READ_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_TEXT_BYTES: usize = 16 << 20;
/// What a request to change a property needs besides the value.
const REQUEST_OVERHEAD: usize = 64;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        UTF8_STRING,
        TEXT,
        PLAIN_TEXT: b"text/plain;charset=utf-8",
        _NET_SUPPORTING_WM_CHECK,
    }
}

/// Offers the desktop's text on gamescope's X server `display` until either
/// connection breaks.
pub(crate) fn share(mut desktop: Desktop, display: &str) -> Result<()> {
    desktop.follow()?;
    let programs = Programs::connect(display)?;
    loop {
        desktop.connection.dispatch_events(&mut desktop.state);
        if desktop.state.finished {
            return Err("the compositor closed the clipboard".into());
        }
        if std::mem::take(&mut desktop.state.changed) {
            programs.offer(desktop.state.text_type().is_some())?;
        }
        while let Some(event) = programs.connection.poll_for_event()? {
            if let Event::SelectionRequest(request) = event {
                programs.answer(&request, || desktop.read())?;
            }
        }
        desktop.wait(programs.connection.stream().as_fd())?;
    }
}

pub(crate) struct Desktop {
    connection: Connection<State>,
    state: State,
}

#[derive(Default)]
struct State {
    copied: Option<Offer>,
    /// The compositor lists an offer's types before it says what it's for.
    announced: Option<Offer>,
    changed: bool,
    finished: bool,
}

struct Offer {
    proxy: ExtDataControlOfferV1,
    types: Vec<CString>,
}

impl State {
    fn text_type(&self) -> Option<&'static CStr> {
        best_text_type(&self.copied.as_ref()?.types)
    }
}

fn best_text_type(offered: &[CString]) -> Option<&'static CStr> {
    TEXT_TYPES
        .into_iter()
        .find(|name| offered.iter().any(|other| other.as_c_str() == *name))
}

impl Desktop {
    /// Uses `socket`, which has to be connected to the compositor already.
    /// Programs in the chamber only have a restricted one.
    ///
    /// # Safety
    ///
    /// No other thread may be running, because this changes the environment.
    pub(crate) unsafe fn connect(socket: OwnedFd) -> Self {
        // SAFETY: promised by the caller.
        unsafe { env::set_var(SOCKET_VARIABLE, socket.into_raw_fd().to_string()) };
        let connection = Connection::connect().expect("the variable is a number");
        // SAFETY: as above.
        unsafe { env::remove_var(SOCKET_VARIABLE) };
        Self {
            connection,
            state: State::default(),
        }
    }

    fn follow(&mut self) -> Result<()> {
        let connection = &mut self.connection;
        connection.blocking_roundtrip()?;
        let seat: WlSeat = connection.bind_singleton(1)?;
        // An ordinary data device only works for the client with the focus.
        let manager: ExtDataControlManagerV1 = connection.bind_singleton(1)?;
        manager.get_data_device_with_cb(connection, seat, on_device_event);
        Ok(connection.blocking_roundtrip()?)
    }

    /// Waits until there is something to read here or on `other`.
    fn wait(&mut self, other: BorrowedFd) -> Result<()> {
        self.connection.flush(IoMode::Blocking)?;
        // SAFETY: the connection stays open while this is used.
        let own = unsafe { BorrowedFd::borrow_raw(self.connection.as_raw_fd()) };
        let mut both = [own, other].map(|fd| PollFd::from_borrowed_fd(fd, PollFlags::IN));
        poll(&mut both, None)?;
        if both[0].revents().is_empty() {
            return Ok(());
        }
        match self.connection.recv_events(IoMode::NonBlocking) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
            result => Ok(result?),
        }
    }

    fn read(&mut self) -> Result<String> {
        let (Some(copied), Some(name)) = (&self.state.copied, self.state.text_type()) else {
            return Err("there is no text".into());
        };
        let (output, input) = pipe()?;
        let proxy = copied.proxy;
        proxy.receive(&mut self.connection, name.into(), input.into());
        self.connection.flush(IoMode::Blocking)?;
        let bytes = read_within(READ_TIMEOUT, OwnedFd::from(output).into())?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

fn on_device_event(context: EventCtx<State, ExtDataControlDeviceV1>) {
    use ext_data_control_device_v1::Event;
    let EventCtx {
        conn, state, event, ..
    } = context;
    let unused = match event {
        Event::DataOffer(proxy) => {
            conn.set_callback_for(proxy, on_offer_event);
            let types = Vec::new();
            state.announced.replace(Offer { proxy, types })
        }
        Event::Selection(id) => {
            state.changed = true;
            let copied = id.and_then(|_| state.announced.take());
            std::mem::replace(&mut state.copied, copied)
        }
        Event::PrimarySelection(Some(_)) => state.announced.take(),
        Event::Finished => {
            state.finished = true;
            None
        }
        _ => None,
    };
    if let Some(offer) = unused {
        offer.proxy.destroy(conn);
    }
}

fn on_offer_event(context: EventCtx<State, ExtDataControlOfferV1>) {
    if let ext_data_control_offer_v1::Event::Offer(name) = context.event
        && let Some(offer) = &mut context.state.announced
        && offer.proxy.id() == context.proxy.id()
    {
        offer.types.push(name);
    }
}

fn read_within(timeout: Duration, mut file: File) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let mut bytes = Vec::new();
    let mut chunk = vec![0; 64 << 10];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let left = Timespec::try_from(left).expect("the timeout is short");
        if poll(&mut [PollFd::new(&file, PollFlags::IN)], Some(&left))? == 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match file.read(&mut chunk)? {
            0 => return Ok(bytes),
            count => bytes.extend_from_slice(&chunk[..count]),
        }
        if bytes.len() > MAX_TEXT_BYTES {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
    }
}

struct Programs {
    connection: RustConnection,
    root: Window,
    window: Window,
    atoms: Atoms,
}

impl Programs {
    fn connect(display: &str) -> Result<Self> {
        let (connection, screen) = x11rb::connect(Some(display))?;
        let root = connection.setup().roots[screen].root;
        let window = connection.generate_id()?;
        connection.create_window(
            0,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new(),
        )?;
        let atoms = Atoms::new(&connection)?.reply()?;
        Ok(Self {
            connection,
            root,
            window,
            atoms,
        })
    }

    fn offer(&self, has_text: bool) -> Result<()> {
        let clipboard = self.atoms.CLIPBOARD;
        let set_owner = |owner| {
            self.connection
                .set_selection_owner(owner, clipboard, x11rb::CURRENT_TIME)
        };
        if has_text {
            set_owner(self.window)?;
        } else if self
            .connection
            .get_selection_owner(clipboard)?
            .reply()?
            .owner
            == self.window
        {
            set_owner(x11rb::NONE)?;
        }
        Ok(self.connection.flush()?)
    }

    fn answer(
        &self,
        request: &SelectionRequestEvent,
        read: impl FnOnce() -> Result<String>,
    ) -> Result<()> {
        // Old clients leave the property empty and expect the target's name.
        let property = match request.property {
            x11rb::NONE => request.target,
            property => property,
        };
        let answered = self.write(request, property, read)?;
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: if answered { property } else { x11rb::NONE },
        };
        self.connection
            .send_event(false, request.requestor, EventMask::NO_EVENT, notify)?;
        Ok(self.connection.flush()?)
    }

    /// Returns `false` if the request can't be answered.
    fn write(
        &self,
        request: &SelectionRequestEvent,
        property: Atom,
        read: impl FnOnce() -> Result<String>,
    ) -> Result<bool> {
        let atoms = &self.atoms;
        // Gamescope would put the text back on the desktop's clipboard, without
        // the files or formatting that were copied with it.
        if self.gamescope()? == Some(request.requestor) {
            return Ok(false);
        }
        let texts = [atoms.UTF8_STRING, atoms.PLAIN_TEXT, atoms.TEXT];
        let latin1 = Atom::from(AtomEnum::STRING);
        if request.target == atoms.TARGETS {
            let [utf8, plain, text] = texts;
            self.connection.change_property32(
                PropMode::REPLACE,
                request.requestor,
                property,
                AtomEnum::ATOM,
                &[atoms.TARGETS, utf8, plain, text, latin1],
            )?;
            return Ok(true);
        }
        if request.target != latin1 && !texts.contains(&request.target) {
            return Ok(false);
        }
        let text = match read() {
            Ok(text) => text,
            Err(error) => {
                eprintln!("supervisor: could not paste: {error}");
                return Ok(false);
            }
        };
        let (kind, bytes) = if request.target == latin1 {
            (latin1, to_latin1(&text))
        } else if request.target == atoms.TEXT {
            (atoms.UTF8_STRING, text.into_bytes())
        } else {
            (request.target, text.into_bytes())
        };
        if bytes.len() + REQUEST_OVERHEAD > self.connection.maximum_request_bytes() {
            eprintln!("supervisor: could not paste: the text is too long");
            return Ok(false);
        }
        self.connection.change_property8(
            PropMode::REPLACE,
            request.requestor,
            property,
            kind,
            &bytes,
        )?;
        Ok(true)
    }

    fn gamescope(&self) -> Result<Option<Window>> {
        let reply = self
            .connection
            .get_property(
                false,
                self.root,
                self.atoms._NET_SUPPORTING_WM_CHECK,
                AtomEnum::ANY,
                0,
                1,
            )?
            .reply()?;
        Ok(reply.value32().and_then(|mut values| values.next()))
    }
}

fn to_latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(c).unwrap_or(b'?'))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn the_best_text_type_is_picked() {
        let offered = [c"text/html", c"STRING", c"UTF8_STRING"].map(CString::from);
        assert_eq!(best_text_type(&offered), Some(c"UTF8_STRING"));
        assert_eq!(best_text_type(&[c"image/png".into()]), None);
    }

    #[test]
    fn latin1_replaces_what_it_lacks() {
        assert_eq!(to_latin1("aé✓"), [b'a', 0xe9, b'?']);
    }

    #[test]
    fn a_silent_owner_does_not_block_forever() {
        let (output, mut input) = pipe().unwrap();
        input.write_all(b"half").unwrap();
        let result = read_within(Duration::from_millis(20), OwnedFd::from(output).into());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }
}
