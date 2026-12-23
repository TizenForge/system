//! One nonblocking client per application. Feed application events to response().
use tizenforge_app::{
    Application, Event,
    messages::{MessagePort, RemotePort},
};
use tizenforge_packages::ApplicationManager;
pub use tizenforge_system_protocol::{
    Action, Apk, Install, InstallRequest, MAX_TIME_SERVERS, Phase, Request, Response, Service, ServiceReason, ServiceState, SystemOption,
    TimeSync, valid_time_server, valid_time_servers,
};
use tizenforge_system_protocol::{
    METADATA, PORT, REPLIES, decode, encode_close, encode_request, encode_set_option, encode_set_service, encode_set_time, encode_use_app,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Home {
    /// The calling app.
    Launcher,
    Samsung,
}

pub struct SystemClient {
    port: MessagePort,
    remote: RemotePort,
    next: u64,
}

impl SystemClient {
    /// Opens a local reply port. The service need not be running yet.
    pub fn new(app: &Application, service_id: &str) -> tizenforge_app::Result<Self> {
        Ok(Self { port: MessagePort::new(app, REPLIES, false)?, remote: RemotePort::new(service_id, PORT, false), next: 0 })
    }

    /// Finds the service of the TV, because its ID depends on the site. The service need not be running yet.
    /// `None` when the TV has no TizenForge System. Needs the privilege `application.info`.
    pub fn for_home(app: &Application) -> tizenforge_app::Result<Option<Self>> {
        ApplicationManager::installed_applications()?
            .into_iter()
            .find(|info| info.metadata.contains_key(METADATA))
            .map(|service| Self::new(app, &service.application_id))
            .transpose()
    }

    /// Returns a correlation ID. Wait for a matching event with a UI timeout.
    /// On a lost write response, refresh Home before offering another change.
    pub fn send(&mut self, request: Request) -> tizenforge_app::Result<u64> {
        self.next = self.next.wrapping_add(1);
        let data = encode_request(self.next, request);
        self.port.send(&data, &self.remote)?;
        Ok(self.next)
    }

    /// Starts, reads or cancels an installation. The reply to each request is the state of the job.
    /// Poll with `InstallRequest::Status` until `Phase::is_final`.
    pub fn install(&mut self, request: &InstallRequest) -> tizenforge_app::Result<u64> {
        self.next = self.next.wrapping_add(1);
        self.port.send(&request.encode(self.next), &self.remote)?;
        Ok(self.next)
    }

    pub fn status(&mut self) -> tizenforge_app::Result<u64> {
        self.send(Request::Status)
    }

    pub fn default_home(&mut self) -> tizenforge_app::Result<u64> {
        self.send(Request::Home)
    }

    /// Makes the calling app or Samsung Home the Home app. The returned ID tracks the reply.
    /// The TV asks the user about a new Home app, so allow 85 seconds. A refusal gives the error `cancelled`.
    pub fn set_default_home(&mut self, home: Home) -> tizenforge_app::Result<u64> {
        self.send(match home {
            Home::Launcher => Request::UseLauncher,
            Home::Samsung => Request::UseSamsung,
        })
    }

    /// Makes another app the Home app. Only the launcher of the site and the TizenForge app can do this, and the other apps
    /// get the error `denied`. The TV asks the user, as for `set_default_home`, but not after a choice in the TizenForge app.
    pub fn set_home_app(&mut self, application_id: &str) -> tizenforge_app::Result<u64> {
        self.next = self.next.wrapping_add(1);
        self.port.send(&encode_use_app(self.next, application_id), &self.remote)?;
        Ok(self.next)
    }

    /// Reads the NTP servers and the result of the last synchronization. The reply is `Response::Time`.
    pub fn time_servers(&mut self) -> tizenforge_app::Result<u64> {
        self.send(Request::Time)
    }

    /// Saves at most four host names or IP addresses, in the order of use. With an empty list, no server corrects the clock.
    /// Only the TizenForge app can do this, and the other apps get the error `denied`. The reply is `Response::Time`, or the
    /// error `invalid` for a list that `valid_time_servers` refuses.
    pub fn set_time_servers(&mut self, servers: &[String]) -> tizenforge_app::Result<u64> {
        self.next = self.next.wrapping_add(1);
        self.port.send(&encode_set_time(self.next, servers), &self.remote)?;
        Ok(self.next)
    }

    /// Reads the options of the service. The reply is `Response::Options`.
    pub fn options(&mut self) -> tizenforge_app::Result<u64> {
        self.send(Request::Options)
    }

    /// Turns an option on or off for the whole TV. The TV asks the user, so allow 85 seconds. The reply is
    /// `Response::Options`, or the error `cancelled` after a refusal.
    pub fn set_option(&mut self, option: SystemOption, on: bool) -> tizenforge_app::Result<u64> {
        self.next = self.next.wrapping_add(1);
        self.port.send(&encode_set_option(self.next, option, on), &self.remote)?;
        Ok(self.next)
    }

    /// Reads the services that start at boot. The reply is `Response::Services`.
    pub fn services(&mut self) -> tizenforge_app::Result<u64> {
        self.send(Request::Services)
    }

    /// Turns a service on or off. The TV asks the user, so allow 85 seconds. The reply is `Response::Services`, and it can
    /// come before the service starts or ends.
    pub fn set_service(&mut self, application_id: &str, on: bool) -> tizenforge_app::Result<u64> {
        self.next = self.next.wrapping_add(1);
        self.port.send(&encode_set_service(self.next, application_id, on), &self.remote)?;
        Ok(self.next)
    }

    /// Ends an app that still runs some time after `ApplicationManager::terminate_background_application`. `process_id` comes
    /// from its running context. Only the launcher and the Home app can do this. The reply `Response::Closing` comes before
    /// the end, so check the running apps after it.
    pub fn close_app(&mut self, application_id: &str, process_id: u32) -> tizenforge_app::Result<u64> {
        self.next = self.next.wrapping_add(1);
        self.port.send(&encode_close(self.next, application_id, process_id), &self.remote)?;
        Ok(self.next)
    }

    /// Match the returned ID with the outstanding installation request. An error for another request also comes here,
    /// because all errors have the same form.
    pub fn install_response(&self, event: &Event) -> Option<(u64, Result<Install, String>)> {
        tizenforge_system_protocol::decode_install(self.reply(event)?)
    }

    pub fn response(&self, event: &Event) -> Option<(u64, Response)> {
        decode(self.reply(event)?)
    }

    fn reply<'a>(&self, event: &'a Event) -> Option<&'a tizenforge_app::Bundle> {
        let Event::MessageReceived(message) = event else {
            return None;
        };
        if message.port_name != REPLIES || message.remote != self.remote {
            return None;
        }
        Some(&message.data)
    }
}
