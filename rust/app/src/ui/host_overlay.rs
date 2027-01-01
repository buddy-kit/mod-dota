//! Windows hosted overlay adapter. Only Buddy owns settings and key registration
//! for opt-in plugin sessions; standalone/older hosts retain their prior behavior.
use super::BuddyApp;
use crate::vulkan_overlay;
use eframe::egui;
use serde::Deserialize;
use std::{path::Path, collections::BTreeMap, time::{Duration,Instant,SystemTime,UNIX_EPOCH}};
#[derive(Deserialize,Clone,PartialEq)]
#[serde(default)]
struct Appearance {opacity:f32,scale_percent:i32,position:Option<[f32;2]>,compact:bool}
impl Default for Appearance {
    fn default()->Self {Self{opacity:1.,scale_percent:100,position:None,compact:false}}
}
impl Appearance {
    fn valid(&self)->bool { (0.35..=1.).contains(&self.opacity)&&(60..=250).contains(&self.scale_percent)&&self.position.is_none_or(|p|p.iter().all(|v|(0. ..=32768.).contains(v))) }
    fn apply(&self,app:&mut BuddyApp) {
        app.prefs.opacity=self.opacity;
        app.prefs.scale_percent=[self.scale_percent;2];
        app.prefs.vulkan_position=self.position.unwrap_or([30.,70.]);
        app.prefs.compact=self.compact;
        let id=if self.compact{"compact-hud"}else{"default"};
        if app.prefs.layouts.profiles.iter().any(|p|p.id==id){app.prefs.layouts.active=id.into();}
    }
}
#[derive(Deserialize,Clone)]
#[serde(default)]
struct Settings { version:u8,enabled:bool,overlay:String,mouse:String,renderers:BTreeMap<String,String>,appearance:BTreeMap<String,Appearance> }
impl Default for Settings {
    fn default()->Self {Self{version:1,enabled:true,overlay:"Alt+D".into(),mouse:"Alt+I".into(),renderers:BTreeMap::new(),appearance:BTreeMap::new()}}
}
#[derive(Deserialize,Clone)]
struct Action {version:u8,session:String,seq:u64,expires_unix_ms:u64,enabled:bool,overlay_toggles:u64,mouse_toggles:u64,#[serde(default)] visible:Option<bool>,#[serde(default)] interactive:Option<bool>,#[serde(default)] foreground:Option<bool>,#[serde(default)] renderer:Option<String>}
#[derive(Clone)]
struct State {next:Instant,enabled:Option<bool>,renderer:Option<String>,appearance:Option<Appearance>,seq:u64,overlay:u64,mouse:u64,report_after:Instant, suppress_mouse_at:Option<u64>}
impl Default for State {
    fn default()->Self { Self{next:Instant::now(),enabled:None,renderer:None,appearance:None,seq:0,overlay:0,mouse:0,report_after:Instant::now(),suppress_mouse_at:None} }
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
pub(super) fn now_ms()->u64{SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64}
impl State {
    // A counter delta is a parity, not a queued action list. Expired packets
    // are acknowledged but never replayed after the game is focused again.
    fn consume(&mut self,a:&Action,session:&str,now:u64)->Option<(bool,bool,bool)>{
        if a.renderer.as_deref().is_some_and(|r|r!="vulkan")||a.version!=1||a.session!=session||a.seq<self.seq||a.overlay_toggles<self.overlay||a.mouse_toggles<self.mouse{return None;}
        if a.seq==self.seq&&(a.overlay_toggles!=self.overlay||a.mouse_toggles!=self.mouse){return None;}
        let live=a.expires_unix_ms>=now&&a.expires_unix_ms<=now.saturating_add(10000)&&a.enabled&&a.foreground.unwrap_or(true);
        let overlay=live&&(a.overlay_toggles-self.overlay)%2==1;
        let mouse=live&&(a.mouse_toggles-self.mouse)%2==1;
        self.seq=a.seq;self.overlay=a.overlay_toggles;self.mouse=a.mouse_toggles;
        Some((live,overlay,mouse))
    }
}
pub(super) fn telemetry_phase(snapshot:Option<&crate::model::UiSnapshot>,now:u64)->(&'static str,&'static str){
    let Some(s)=snapshot.filter(|s|s.live.is_some()) else{return ("waiting","Waiting for Dota telemetry");};
    if s.health.last_received.is_none_or(|t|t<0||now.saturating_sub(t as u64)>15000){("stale","Waiting for fresh Dota telemetry")}
    else {("ready","Dota Vulkan HUD")}
}
pub(super) fn poll(app:&mut BuddyApp,ctx:&egui::Context){
    if !managed() {return;}
    let id=egui::Id::new("buddy-host-overlay-v1");
    let mut state=ctx.data_mut(|d|d.get_temp::<State>(id)).unwrap_or_default();
    if Instant::now()<state.next { return; }
    state.next=Instant::now()+Duration::from_millis(100);
    if let Some(s)=settings(){
        let appearance=s.appearance.get("dota2").filter(|a|a.valid()).cloned().unwrap_or_default();
        if state.appearance.as_ref()!=Some(&appearance){appearance.apply(app);state.appearance=Some(appearance);}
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
            if let Some(a)=a.as_ref() && let (Some(visible),Some(interactive))=(a.visible,a.interactive) {
                app.overlay=visible;
                if mouse {state.suppress_mouse_at=None;}
                app.interactive=visible&&interactive&&state.suppress_mouse_at!=Some(a.mouse_toggles);
            } else {
                if show {app.overlay=!app.overlay;if !app.overlay{app.interactive=false;}}
                if mouse {app.overlay=true;app.interactive=!app.interactive;}
            }
            if show||mouse {app.vulkan.last_shortcut=Instant::now();}
        }
        _=>{app.interactive=false;if let Some(a)=a.as_ref() && a.session==session && a.seq==state.seq && let Some(v)=a.visible {app.overlay=a.enabled&&v&&state.enabled==Some(true);}}
    }
    if Instant::now()>=state.report_after {
        state.report_after=Instant::now()+Duration::from_secs(1);
        if let Some(path)=std::env::var_os("BUDDY_OVERLAY_STATUS_V1") {
            let (phase,detail)=app.hosted_overlay_status();
            let report=serde_json::json!({"version":1,"session":session,"seq":state.seq,"updated_unix_ms":now_ms(),"state":phase,"renderer":"vulkan","detail":detail});
            let path=Path::new(&path);
            if path.file_name().is_some_and(|n|n=="status.json") && std::env::var_os("BUDDY_OVERLAY_ACTIONS_V1").is_some_and(|a|Path::new(&a).parent()==path.parent()) && let Some(dir)=path.parent() {
                if let Ok(mut tmp)=tempfile::NamedTempFile::new_in(dir) {
                    if serde_json::to_writer(&mut tmp,&report).is_ok() {let _=tmp.persist(path);}
                }
            }
        }
    }
    ctx.data_mut(|d|d.insert_temp(id,state));
}
pub(super) fn release_mouse(ctx:&egui::Context){
    let id=egui::Id::new("buddy-host-overlay-v1");
    ctx.data_mut(|d|if let Some(mut s)=d.get_temp::<State>(id){s.suppress_mouse_at=Some(s.mouse);d.insert_temp(id,s);});
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn telemetry_wait_and_stale_are_not_ready(){
        assert_eq!(telemetry_phase(None,1000).0,"waiting");
        let mut s=crate::model::UiSnapshot::default();s.live=Some(serde_json::json!({}));s.health.last_received=Some(1000);
        assert_eq!(telemetry_phase(Some(&s),1001).0,"ready");
        assert_eq!(telemetry_phase(Some(&s),20000).0,"stale");
    }
    #[test]fn appearance_defaults_and_validation(){
        let a:Appearance=serde_json::from_str("{}").unwrap();assert!(a.valid());assert_eq!(a.scale_percent,100);assert!(a.position.is_none());
        let a:Appearance=serde_json::from_str(r#"{"opacity":0.1}"#).unwrap();assert!(!a.valid());
    }
    #[test]fn lease_and_counter_validation(){
        let mut s=State::default();let mut a=Action{version:1,session:"test".into(),seq:1,expires_unix_ms:1100,enabled:true,overlay_toggles:1,mouse_toggles:0,visible:None,interactive:None,foreground:None,renderer:None};
        assert_eq!(s.consume(&a,"other",1000),None);
        assert_eq!(s.consume(&a,"test",1000),Some((true,true,false)));
        assert_eq!(s.consume(&a,"test",1000),Some((true,false,false)));
        a.overlay_toggles=3;assert_eq!(s.consume(&a,"test",1000),None);
        a.seq=2;assert_eq!(s.consume(&a,"test",1000),Some((true,false,false)));
        a.seq=3;a.mouse_toggles=1;assert_eq!(s.consume(&a,"test",1200),Some((false,false,false)));
        a.expires_unix_ms=1300;a.seq=4;assert_eq!(s.consume(&a,"test",1200),Some((true,false,false)));
    }
}
