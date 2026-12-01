//! Plan-E8 runtime witness.
//!
//! The wasmos-email-guest-reference WASI Preview 2 component
//! exports `local:indexer-guest/scenario.run-scenario` and imports
//! `wasmos:email/{accounts, mailboxes, events}@0.1.0`. This host
//! wires scripted impls, links through wasmtime's component-model
//! Linker, invokes the guest's `run-scenario`, and returns the
//! Summary.

use std::path::Path;

use anyhow::Result;
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

wasmtime::component::bindgen!({
    path: "../wasmos-email-component-indexer/guest/wit",
    world: "indexer-guest",
    imports: { default: trappable },
});

use self::exports::local::indexer_guest::scenario::Summary;
use self::wasmos::email::{events, mailboxes, types};

/// Scripted mailbox.
#[derive(Debug, Clone)]
pub struct ScriptedMailbox {
    pub id: String,
    pub name: String,
    pub role: String,
}

/// Scripted event.
#[derive(Debug, Clone)]
pub struct ScriptedEvent {
    pub id: String,
    pub state: String,
}

/// Script controlling host responses.
#[derive(Debug, Clone)]
pub struct Script {
    pub mailboxes: Vec<ScriptedMailbox>,
    pub next_event: Option<ScriptedEvent>,
}

/// Host state.
pub struct Host {
    table: ResourceTable,
    wasi: WasiCtx,
    script: Script,
}

impl WasiView for Host {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl types::Host for Host {}

impl mailboxes::Host for Host {
    fn list_all(
        &mut self,
        _account: types::AccountId,
        _page: types::PageRequest,
    ) -> Result<std::result::Result<mailboxes::Page, types::EmailError>> {
        let items = self
            .script
            .mailboxes
            .iter()
            .map(|m| mailboxes::Mailbox {
                id: m.id.clone(),
                name: m.name.clone(),
                role: m.role.clone(),
                message_count: 0,
                unread_count: 0,
            })
            .collect();
        Ok(Ok(mailboxes::Page {
            items,
            page: types::PageInfo {
                next: None,
                complete: true,
            },
        }))
    }

    fn get_one(
        &mut self,
        _id: types::MailboxId,
    ) -> Result<std::result::Result<mailboxes::Mailbox, types::EmailError>> {
        Ok(Err(types::EmailError {
            code: types::ErrorCode::NotFound,
            message: "not scripted".into(),
            retryable: false,
            retry_after_ms: None,
        }))
    }
}

impl events::Host for Host {
    fn poll(
        &mut self,
        _account: types::AccountId,
        _subscriber: String,
    ) -> Result<std::result::Result<Option<events::Event>, types::EmailError>> {
        Ok(Ok(self.script.next_event.as_ref().map(|e| events::Event {
            seq: 1,
            account: "acc".to_string(),
            payload: events::Payload::SubmissionStateChanged(e.id.clone()),
        })))
    }

    fn ack(
        &mut self,
        _subscriber: String,
        _account: types::AccountId,
        _seq: u64,
    ) -> Result<std::result::Result<(), types::EmailError>> {
        Ok(Ok(()))
    }
}

/// Load the guest component, link email imports to scripted host
/// impls, invoke `run-scenario`, return the Summary.
pub fn run_scenario(component_path: &Path, script: Script) -> Result<Summary> {
    let mut config = Config::new();
    config.wasm_component_model(true);
    let engine = Engine::new(&config)?;
    let component = Component::from_file(&engine, component_path)?;

    let host = Host {
        table: ResourceTable::new(),
        wasi: WasiCtxBuilder::new()
            .inherit_stdout()
            .inherit_stderr()
            .build(),
        script,
    };

    let mut linker: Linker<Host> = Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
    IndexerGuest::add_to_linker::<Host, HasSelf<Host>>(&mut linker, |s| s)?;

    let mut store = Store::new(&engine, host);
    let bindings = IndexerGuest::instantiate(&mut store, &component, &linker)?;
    let summary = bindings
        .local_indexer_guest_scenario()
        .call_run_scenario(&mut store)?;
    Ok(summary)
}
