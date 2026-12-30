//! Which D-Bus a service talks on (the SDK's: axiokyn_base::bus).

use axiokyn_base::bus;
pub use axiokyn_base::bus::Error;

/// The bus a service connects to. The app uses [`Bus::Session`]; tests and
/// tools can point a service at a private bus or an already open connection
/// (a peer-to-peer one too: names are then skipped).
#[derive(Clone, Default)]
pub enum Bus {
    #[default]
    Session,
    System,
    /// A D-Bus address, `unix:path=/run/…`.
    Address(String),
    Connection(bus::Bus),
}

impl Bus {
    /// Opens the bus. The last clone that goes closes the connection, and
    /// with it go its names and what it serves.
    pub fn connect(&self) -> Result<bus::Bus, Error> {
        match self {
            Bus::Session => bus::Bus::session(),
            Bus::System => bus::Bus::system(),
            Bus::Address(address) => bus::Bus::at(address),
            Bus::Connection(conn) => Ok(conn.clone()),
        }
    }
}

/// Nothing at `path` from now on, for a connection that stays open.
pub(crate) fn take_off(conn: &bus::Bus, path: &str) {
    conn.serve(path, false, |_, m| Err(Error::unknown(&m.member)));
}
