//! The Paseo daemon as a [`Backend`]. It takes the addresses that no other backend takes.

use super::backend::{Address, Backend, Link, Running};
use super::connection::run_connection;
use crate::connection::Connection;

pub(super) struct Paseo;

impl Backend for Paseo {
    fn takes(&self, _url: &str) -> bool {
        true
    }

    fn check(&self, url: &str) -> Result<Address, &'static str> {
        let target = Connection::parse(url)?;
        Ok(if target.rememberable() { Address::Plain } else { Address::Secret })
    }

    /// A relay link holds a key.
    fn shown(&self, url: &str) -> String {
        let relay = Connection::parse(url).is_ok_and(|target| target.relay.is_some());
        if relay { "Paseo relay".into() } else { url.to_owned() }
    }

    fn run<'a>(&'a self, link: &'a mut Link) -> Running<'a> {
        Box::pin(run_connection(link))
    }
}
