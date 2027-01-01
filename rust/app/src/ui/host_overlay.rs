//! Windows hosted overlay adapter. Only Buddy owns settings and key registration
//! for opt-in plugin sessions; standalone/older hosts retain their prior behavior.
use super::BuddyApp;
use crate::vulkan_overlay;
use eframe::egui;
use serde::Deserialize;
use std::{path::Path, collections::BTreeMap, time::{Duration,Instant,SystemTime,UNIX_EPOCH}};
#[derive(Deserialize,Clone)]
#[serde(default)]
struct Settings { version:u8,enabled:bool,overlay:String,mouse:String,renderers:BTreeMap<String,String> }
impl Default for Settings {
    fn default()->Self {Self{version:1,enabled:true,overlay:"Alt+D".into(),mouse:"Alt+I".into(),renderers:BTreeMap::new()}}
}
#[derive(Deserialize,Clone)]
struct Action {version:u8,session:String,seq:u64,expires_unix_ms:u64,enabled:bool,overlay_toggles:u64,mouse_toggles:u64}
#[derive(Clone)]
struct State {next:Instant,enabled:Option<bool>,renderer:Option<String>,seq:u64,overlay:u64,mouse:u64}
impl Default for State {
    fn default()->Self { Self{next:Instant::now(),enabled:None,renderer:None,seq:0,overlay:0,mouse:0} }
}
fn read<T:serde::de::DeserializeOwned>(path:&Path,max:u64)->Option<T> {
    let m=path.symlink_metadata().ok()?;
    if !m.is_file() || m.len()>max {return None;}
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}
pub(super) fn managed()->bool {
    std::env::var_os("BUDDY_OVERLAY_ACTIONS_V1").is_some() && std::env::var_os("BUDDY_OVERLAY_SESSION_V1").is_some() && std::env::var_os("BUDDY_OVERLAY_SETTINGS_V1").is_some()
}
fn settings()->Option<Settings>{
    let s:Settings=read(Path::new(&std::env::var_os("BUDDY_OVERLAY_SETTINGS_V1")?),16384)?;
    (s.version==1).then_some(s)
}
pub(super) fn names()->Option<[String;2]>{
    if !managed(){return None;}
    let s=settings()?;Some([s.overlay,s.mouse])
}
fn now_ms()->u64{SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64}
impl State {
    // A counter delta is a parity, not a queued action list. Expired packets
    // are acknowledged but never replayed after the game is focused again.
    fn consume(&mut self,a:&Action,session:&str,now:u64)->Option<(bool,bool,bool)>{
        if a.version!=1||a.session!=session||a.seq<self.seq||a.overlay_toggles<self.overlay||a.mouse_toggles<self.mouse{return None;}
        if a.seq==self.seq&&(a.overlay_toggles!=self.overlay||a.mouse_toggles!=self.mouse){return None;}
        let live=a.expires_unix_ms>=now&&a.expires_unix_ms<=now.saturating_add(10000)&&a.enabled;
        let overlay=live&&(a.overlay_toggles-self.overlay)%2==1;
        let mouse=live&&(a.mouse_toggles-self.mouse)%2==1;
        self.seq=a.seq;self.overlay=a.overlay_toggles;self.mouse=a.mouse_toggles;
        Some((live,overlay,mouse))
    }
}
pub(super) fn poll(app:&mut BuddyApp,ctx:&egui::Context){
    if !managed() {return;}
    let id=egui::Id::new("buddy-host-overlay-v1");
    let mut state=ctx.data_mut(|d|d.get_temp::<State>(id)).unwrap_or_default();
    if Instant::now()<state.next { return; }
    state.next=Instant::now()+Duration::from_millis(100);
    if let Some(s)=settings(){
        if state.enabled!=Some(s.enabled){
            app.overlay=s.enabled;app.interactive=false;state.enabled=Some(s.enabled);
        }
        let requested=s.renderers.get("dota2").map(String::as_str).unwrap_or("auto");
        // Embedded Windows Dota supports only Vulkan. Host capability
        // advertises exactly this. Unsupported tampered choices are ignored.
        if matches!(requested,"auto"|"vulkan") && state.renderer.as_deref()!=Some(requested){
            app.apply_hosted_renderer(vulkan_overlay::Mode::Vulkan);state.renderer=Some(requested.into());
        }
    }
    let a=std::env::var_os("BUDDY_OVERLAY_ACTIONS_V1").and_then(|p|read::<Action>(Path::new(&p),4096));
    let session=std::env::var("BUDDY_OVERLAY_SESSION_V1").unwrap_or_default();
    match a.as_ref().and_then(|a|state.consume(a,&session,now_ms())){
        Some((true,show,mouse)) if state.enabled==Some(true)=>{
            if show {app.overlay=!app.overlay;if !app.overlay{app.interactive=false;}}
            if mouse {app.overlay=true;app.interactive=!app.interactive;}
            if show||mouse {app.vulkan.last_shortcut=Instant::now();}
        }
        _=>{app.interactive=false;}
    }
    ctx.data_mut(|d|d.insert_temp(id,state));
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn lease_and_counter_validation(){
        let mut s=State::default();let mut a=Action{version:1,session:"test".into(),seq:1,expires_unix_ms:1100,enabled:true,overlay_toggles:1,mouse_toggles:0};
        assert_eq!(s.consume(&a,"other",1000),None);
        assert_eq!(s.consume(&a,"test",1000),Some((true,true,false)));
        assert_eq!(s.consume(&a,"test",1000),Some((true,false,false)));
        a.overlay_toggles=3;assert_eq!(s.consume(&a,"test",1000),None);
        a.seq=2;assert_eq!(s.consume(&a,"test",1000),Some((true,false,false)));
        a.seq=3;a.mouse_toggles=1;assert_eq!(s.consume(&a,"test",1200),Some((false,false,false)));
        a.expires_unix_ms=1300;a.seq=4;assert_eq!(s.consume(&a,"test",1200),Some((true,false,false)));
    }
}
