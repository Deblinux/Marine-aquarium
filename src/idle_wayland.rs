//! Attesa di inattivita' nativa Wayland tramite il protocollo `ext-idle-notify-v1`
//! (supportato da KDE Plasma, wlroots/sway, COSMIC, ecc.).
//!
//! Uso (dal binario principale):  marine_aquarium --wait-idle <millisecondi>
//! Codici di uscita: 0 = utente inattivo da <ms>, 2 = protocollo non supportato, 1 = errore.

use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;

struct IdleState {
    idled: bool,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for IdleState {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for IdleState {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotifierV1, ()> for IdleState {
    fn event(
        _: &mut Self,
        _: &ExtIdleNotifierV1,
        _: <ExtIdleNotifierV1 as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for IdleState {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_idle_notification_v1::Event::Idled = event {
            state.idled = true;
        }
    }
}

/// Blocca fino a quando l'utente e' inattivo da `timeout_ms`. Ritorna il codice di uscita.
pub fn wait_idle(timeout_ms: u32) -> i32 {
    let Ok(conn) = Connection::connect_to_env() else {
        return 1;
    };
    let Ok((globals, mut queue)) = registry_queue_init::<IdleState>(&conn) else {
        return 1;
    };
    let qh = queue.handle();

    let Ok(notifier) = globals.bind::<ExtIdleNotifierV1, _, _>(&qh, 1..=1, ()) else {
        return 2;
    };
    let Ok(seat) = globals.bind::<wl_seat::WlSeat, _, _>(&qh, 1..=1, ()) else {
        return 2;
    };

    // Rispetta gli "inhibitor" (video a schermo intero, ecc.), come un normale screensaver.
    let _notification = notifier.get_idle_notification(timeout_ms, &seat, &qh, ());

    let mut state = IdleState { idled: false };
    while !state.idled {
        if queue.blocking_dispatch(&mut state).is_err() {
            return 1;
        }
    }
    0
}
