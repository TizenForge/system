//! The questions to the user, and the work after an answer.
use super::Owner;
use super::request::{Action, error};
use crate::ask::{Asking, Question};
use crate::{jobs, options};
use tizenforge_app::Bundle;
use tizenforge_app::messages::RemotePort;
use tizenforge_system_core::clock;
use tizenforge_system_protocol::{Request, Response, encode};

impl Owner<'_> {
    pub(super) fn ask(&mut self, id: u64, question: Question, remote: RemotePort) {
        // Each option is for a root helper.
        if matches!(question, Question::Option(..)) && !jobs::has_root(self.app) {
            return self.send(&remote, error(id, "no-root"));
        }
        // Nobody answers in the smoke test, and its worker changes nothing.
        if option_env!("TF_SYSTEM_CHECK").is_some() {
            return self.accept(id, question, remote);
        }
        let asking = if self.asking.is_some() { Err("busy") } else { Asking::new(self.app, &self.dir, (id, question), remote.clone()) };
        match asking {
            Ok(asking) => {
                log::info!("system: {} asks: {:?}", remote.application_id, asking.question);
                self.asking = Some(asking);
            }
            Err(code) => self.send(&remote, error(id, code)),
        }
    }

    pub(super) fn check_answer(&mut self) {
        // The answer stays in its file until another change ends.
        if self.pending.is_some() {
            return;
        }
        let Some(asking) = &mut self.asking else {
            return;
        };
        match asking.decision(self.app, &self.dir) {
            None => {}
            Some(false) => self.refuse(),
            Some(true) => {
                if let Some(mut asking) = self.asking.take() {
                    asking.close(true);
                    self.accept(asking.id, asking.question, asking.remote);
                }
            }
        }
    }

    pub(super) fn refuse(&mut self) {
        if let Some(mut asking) = self.asking.take() {
            asking.close(false);
            self.send(&asking.remote, error(asking.id, "cancelled"));
        }
    }

    /// Runs a request after the user accepted it.
    pub(super) fn accept(&mut self, id: u64, question: Question, remote: RemotePort) {
        match question {
            Question::Home(target) => self.act(Action::Worker(id, Request::UseLauncher, target), remote),
            Question::Option(option, on) => {
                let reply = match options::save(&self.dir, option, on) {
                    Ok(()) => {
                        log::info!("system: {} set {} to {on}", remote.application_id, option.name());
                        encode(id, Response::Options(options::all(&self.dir)))
                    }
                    Err(e) => {
                        log::warn!("system: cannot save {}: {e}", option.name());
                        error(id, "unavailable")
                    }
                };
                self.send(&remote, reply);
            }
            Question::Service(service, _, on) => self.set_service(id, &service, on, &remote),
        }
    }

    /// Saves a new list and lets the time service start a synchronization at once.
    pub(super) fn set_time(&mut self, id: u64, servers: &[String], remote: &RemotePort) {
        if clock::servers(&self.dir) != servers
            && let Err(e) = clock::save_servers(&self.dir, servers)
        {
            log::warn!("system: cannot save the time servers: {e}");
            return self.send(remote, error(id, "unavailable"));
        }
        // A running service gets the request as an event, and a stopped one starts.
        self.clock.worker_starts(&self.dir, clock::since_boot());
        self.start_worker("time", Bundle::default());
        log::info!("system: {} set the time servers {servers:?}", remote.application_id);
        self.send(remote, encode(id, Response::Time { servers: servers.into(), last: clock::last(&self.dir) }));
    }
}
