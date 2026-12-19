//! The one connection to Bambu Cloud for the whole run of the program, shared by printing
//! and the printer tab. Starting it costs several seconds (the plugin loads and signs in), so
//! it is started once, early where it is likely to be needed, and then kept.

use super::app;
use crate::engine::cloud::{self, Client, Command, Printer, Reply};
use crate::engine::i18n::{lang, tr};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};

/// Error title and text, in the language of the moment.
pub type Failure = (String, String);
type Ready = Box<dyn FnOnce(Result<String, Failure>)>;
type Step = Box<dyn FnMut(Reply)>;
type Answer = Box<dyn FnOnce(Reply)>;

enum Link {
    Idle,
    Starting,
    Ready(String),
}

pub struct Session {
    link: RefCell<Link>,
    client: RefCell<Option<Arc<Mutex<Client>>>>,
    cancel: RefCell<Option<Box<dyn Fn()>>>,
    waiting: RefCell<Vec<Ready>>,
    queue: RefCell<VecDeque<(Command, Step, Answer)>>,
    busy: Cell<bool>,
    /// The printer list as last read, for a quick start of the printer tab.
    pub printers: RefCell<Option<Vec<Printer>>>,
    /// Who waits for the printer list that is being read.
    listing: RefCell<Option<Vec<Answer>>>,
}

thread_local! {
    static SESSION: Rc<Session> = Rc::new(Session {
        link: RefCell::new(Link::Idle),
        client: RefCell::new(None),
        cancel: RefCell::new(None),
        waiting: RefCell::new(Vec::new()),
        queue: RefCell::new(VecDeque::new()),
        busy: Cell::new(false),
        printers: RefCell::new(None),
        listing: RefCell::new(None),
    });
}

pub fn session() -> Rc<Session> {
    SESSION.with(Rc::clone)
}

fn internal() -> Reply {
    Reply::Failed { title: tr("Interner Fehler", "Internal error").into(), text: tr("Versuche es noch einmal.", "Try again.").into() }
}

/// Starts the connection in the background, and reads the printers and the state of the
/// last printer, so that the printer tab and printing are ready when they are opened.
/// Shows nothing; errors wait until someone opens the tab.
pub fn prepare() {
    let s = session();
    if !matches!(*s.link.borrow(), Link::Idle) {
        return;
    }
    let last = app().config.borrow().last_printer.clone();
    let s2 = s.clone();
    s.connect(move |r| {
        if r.is_err() {
            return;
        }
        s2.list_printers(move |_| {});
        if !last.is_empty() {
            session().send(Command::Status { dev_id: last }, |_| {}, |_| {});
        }
    });
}

impl Session {
    /// Runs `ready` with the name of the account once the connection is there, starting it
    /// if needed. At once if it is there already.
    pub fn connect(self: &Rc<Self>, ready: impl FnOnce(Result<String, Failure>) + 'static) {
        let state = match &*self.link.borrow() {
            Link::Ready(user) => Some(user.clone()),
            Link::Starting => None,
            Link::Idle => None,
        };
        if let Some(user) = state {
            return ready(Ok(user));
        }
        self.waiting.borrow_mut().push(Box::new(ready));
        if matches!(*self.link.borrow(), Link::Starting) {
            return;
        }
        let setup = match &*app().studio.borrow() {
            Ok(studio) => cloud::setup(studio, lang()).map_err(|p| (p.title, p.text)),
            Err(missing) => {
                let p = missing.problem();
                Err((p.title, p.text))
            }
        };
        let setup = match setup {
            Ok(s) => s,
            Err(e) => return self.finish(Err(e)),
        };
        *self.link.borrow_mut() = Link::Starting;
        let s = self.clone();
        app().spawn(move || Client::start(&setup), || {}, move |r| match r {
            Some(Ok((client, user))) => {
                *s.cancel.borrow_mut() = Some(Box::new(client.canceller()));
                *s.client.borrow_mut() = Some(Arc::new(Mutex::new(client)));
                *s.link.borrow_mut() = Link::Ready(user.clone());
                s.finish(Ok(user));
                s.pump();
            }
            Some(Err(e)) => s.finish(Err(e)),
            None => {
                let Reply::Failed { title, text } = internal() else { unreachable!() };
                s.finish(Err((title, text)));
            }
        });
    }

    fn finish(&self, r: Result<String, Failure>) {
        if let Err((title, text)) = &r {
            *self.link.borrow_mut() = Link::Idle;
            self.fail_queue(&Reply::Failed { title: title.clone(), text: text.clone() });
        }
        let waiting = std::mem::take(&mut *self.waiting.borrow_mut());
        for ready in waiting {
            ready(r.clone());
        }
    }

    /// Sends a command once the connection is there; one at a time, in order. `step` gets
    /// the progress of a print, `answer` the reply.
    pub fn send(self: &Rc<Self>, command: Command, step: impl FnMut(Reply) + 'static, answer: impl FnOnce(Reply) + 'static) {
        self.queue.borrow_mut().push_back((command, Box::new(step), Box::new(answer)));
        self.pump();
    }

    /// The printer list, kept for the next time. Asking while it is being read waits for
    /// that answer instead of asking twice.
    pub fn list_printers(self: &Rc<Self>, answer: impl FnOnce(Reply) + 'static) {
        if let Some(waiting) = &mut *self.listing.borrow_mut() {
            return waiting.push(Box::new(answer));
        }
        *self.listing.borrow_mut() = Some(vec![Box::new(answer)]);
        let s = self.clone();
        self.send(Command::Printers, |_| {}, move |r| {
            if let Reply::Printers { list } = &r {
                *s.printers.borrow_mut() = Some(list.clone());
            }
            let waiting = s.listing.borrow_mut().take().unwrap_or_default();
            for answer in waiting {
                answer(r.clone());
            }
        });
    }

    fn pump(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let Some(client) = self.client.borrow().clone() else { return };
        let Some((command, mut step, answer)) = self.queue.borrow_mut().pop_front() else { return };
        self.busy.set(true);
        let (tx, rx) = channel();
        let work = move || {
            let Ok(mut c) = client.lock() else { return (internal(), false) };
            let reply = c.request(&command, |r| {
                let _ = tx.send(r.clone());
            });
            let alive = c.alive();
            (reply, alive)
        };
        let tick = move || {
            while let Ok(r) = rx.try_recv() {
                step(r);
            }
        };
        let s = self.clone();
        app().spawn(work, tick, move |r| {
            s.busy.set(false);
            let (reply, alive) = r.unwrap_or_else(|| (internal(), true));
            if !alive {
                // the plugin crashed: the next use starts it again
                *s.client.borrow_mut() = None;
                *s.cancel.borrow_mut() = None;
                *s.link.borrow_mut() = Link::Idle;
                let gone = if matches!(reply, Reply::Failed { .. }) { reply.clone() } else { internal() };
                s.fail_queue(&gone);
            }
            answer(reply);
            s.pump();
        });
    }

    /// Answers every waiting command with `reply`, when there is no connection to send it on.
    fn fail_queue(&self, reply: &Reply) {
        let queue = std::mem::take(&mut *self.queue.borrow_mut());
        for (_, _, answer) in queue {
            answer(reply.clone());
        }
    }

    /// Takes back a print that waits in the queue, and asks one that is being sent to stop.
    pub fn cancel_print(&self) {
        let (prints, rest): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut *self.queue.borrow_mut()).into_iter().partition(|(c, _, _)| matches!(c, Command::Print(_)));
        *self.queue.borrow_mut() = rest;
        for (_, _, answer) in prints {
            answer(Reply::Failed { title: tr("Abgebrochen", "Cancelled").into(), text: tr("Der Druck wurde nicht gesendet.", "The print was not sent.").into() });
        }
        if let Some(c) = &*self.cancel.borrow() {
            c();
        }
    }
}
