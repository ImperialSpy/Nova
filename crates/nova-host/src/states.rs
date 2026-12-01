//! Texture states as VIctory's victory-gpu host.rs keeps them (`HostList::transition` and the submission's prelude):
//! a list notes the state each texture must be in at its first use and records barriers only between its own uses;
//! at submission a short prelude list brings every texture from the state it is really in (the last list that ran
//! left it there) to the one the list starts with. No list puts a texture back in COMMON, and no barrier names a
//! state the texture is not in (one with a wrong before state hangs the GPU, with no word from the debug layer).

use std::collections::HashMap;
use std::sync::Mutex;

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use crate::present::transition;

/// One list's textures: the state each must be in when the list starts, the one it leaves them in.
#[derive(Default)]
pub struct ListStates(HashMap<usize, (D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES, ID3D12Resource)>);

impl ListStates {
    /// `t` is to be in `wanted` from here on in `list`: a barrier if the list already used it in another state.
    pub fn want(&mut self, list: &ID3D12GraphicsCommandList, t: &ID3D12Resource, wanted: D3D12_RESOURCE_STATES) {
        // NOVA_LITWATCH (draw/litwatch.rs): the lit target put in a state (first use in the list, or a change).
        if crate::draw::litwatch::on() && self.0.get(&(t.as_raw() as usize)).is_none_or(|e| e.1 != wanted) {
            crate::draw::litwatch::touch(list, t, || format!("state {:#x}", wanted.0));
        }
        match self.0.get_mut(&(t.as_raw() as usize)) {
            None => {
                self.0.insert(t.as_raw() as usize, (wanted, wanted, t.clone()));
            }
            Some(e) if e.1 != wanted => {
                // SAFETY: an open list; the texture is in e.1 there.
                unsafe { list.ResourceBarrier(&[transition(t, e.1, wanted)]) };
                e.1 = wanted;
            }
            Some(_) => {}
        }
    }

    /// The state `t` is in at this point of the list, if the list used it.
    pub fn current(&self, t: &ID3D12Resource) -> Option<D3D12_RESOURCE_STATES> {
        self.0.get(&(t.as_raw() as usize)).map(|e| e.1)
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Empties the list's record, handing back its textures (kept alive until the GPU ran the list).
    pub fn take_textures(&mut self) -> Vec<ID3D12Resource> {
        self.0.drain().map(|(_, (_, _, t))| t).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The state every texture a submission used is in after it (from the last list that used it).
static NOW: Mutex<Option<HashMap<usize, (D3D12_RESOURCE_STATES, ID3D12Resource)>>> = Mutex::new(None);

/// The barriers that bring `states`' textures to where the list starts, and the states it leaves; called in
/// submission order, under the queue's lock.
pub fn prelude(states: &ListStates) -> Vec<D3D12_RESOURCE_BARRIER> {
    let mut now = NOW.lock().unwrap_or_else(|e| e.into_inner());
    let now = now.get_or_insert_with(HashMap::new);
    let mut barriers = Vec::new();
    for (&key, (first, last, t)) in &states.0 {
        let was = now.get(&key).map_or(D3D12_RESOURCE_STATE_COMMON, |e| e.0);
        if was != *first {
            barriers.push(transition(t, was, *first));
        }
        now.insert(key, (*last, t.clone()));
    }
    barriers
}

/// The title let a texture go: its state is no longer kept (a texture made later at the same address starts in
/// COMMON).
pub fn forget(t: &ID3D12Resource) {
    if let Some(now) = NOW.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        now.remove(&(t.as_raw() as usize));
    }
}
