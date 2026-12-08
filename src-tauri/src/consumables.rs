use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;

const MASTER: &[(&str, &str, &str)] = &[
("TONER_BLACK","Toner – Black (K)","toner"),("TONER_CYAN","Toner – Cyan (C)","toner"),("TONER_MAGENTA","Toner – Magenta (M)","toner"),("TONER_YELLOW","Toner – Yellow (Y)","toner"),
("DRUM_BLACK","Drum – Black","drum"),("DRUM_CYAN","Drum – Cyan","drum"),("DRUM_MAGENTA","Drum – Magenta","drum"),("DRUM_YELLOW","Drum – Yellow","drum"),("DRUM_AIO","Drum – All-in-One (Xerox)","drum"),
("DEV_UNIT_BLACK","Developer Unit – Black","developer"),("DEV_UNIT_CYAN","Developer Unit – Cyan","developer"),("DEV_UNIT_MAGENTA","Developer Unit – Magenta","developer"),("DEV_UNIT_YELLOW","Developer Unit – Yellow","developer"),("DEV_ROLLER","Developer Roller","developer"),("DEV_POWDER","Developer Powder","developer"),("DEV_BUSH","Developer Bush","developer"),("DEV_SEAL","Developer Seal","developer"),("DEV_SENSOR","Developer Sensor","developer"),("DEV_CLEANED","Developer Cleaned","developer"),("DEV_ADJUSTED","Developer Adjusted","developer"),
("LASER_CLEAN_BLACK","Laser System Clean – Black","laser"),("LASER_CLEAN_CYAN","Laser System Clean – Cyan","laser"),("LASER_CLEAN_MAGENTA","Laser System Clean – Magenta","laser"),("LASER_CLEAN_YELLOW","Laser System Clean – Yellow","laser"),
("TRANSFER_BELT","Transfer Belt (IBT Belt)","transfer"),("TRANSFER_BELT_CLEANER","IBT Belt Cleaner","transfer"),("TRANSFER_ROLLER","Transfer Roller","transfer"),("SECOND_BIAS_ROLLER","2nd Bias Roller","transfer"),("SECOND_BIAS_CLEANER","2nd Bias Cleaner","transfer"),
("FUSER_UNIT","Fuser Unit","fuser"),("FUSER_FILM","Fuser Film","fuser"),("FUSER_PRESSURE_ROLLER","Fuser Pressure Roller","fuser"),("FUSER_HEAT_SINK","Fuser Heat Sink","fuser"),("FUSER_BUSH","Fuser Bush","fuser"),("FUSER_KIT","Fuser Kit","fuser"),
("T1_PICKUP","Tray 1 Pickup Roller","roller"),("T2_PICKUP","Tray 2 Pickup Roller","roller"),("T3_PICKUP","Tray 3 Pickup Roller","roller"),("T4_PICKUP","Tray 4 Pickup Roller","roller"),("T5_PICKUP","Tray 5 Pickup Roller","roller"),("BYPASS_PICKUP","Bypass Pickup Roller","roller"),("ADF_PICKUP","ADF Pickup Roller","roller"),("SEPARATION_PAD","Separation Pad","roller"),("GENERIC_FEED_ROLLER","Paper Feed Roller (Generic)","roller"),
("WASTE_TONER","Waste Toner Box","waste"),("CLEANING_UNIT","Cleaning Unit","waste")
];

fn open_existing(path: &Path) -> Result<Connection,String> {
 if !path.is_file() { return Err(format!("Consumables database file not found: {}",path.display())); }
 let conn=Connection::open_with_flags(path,OpenFlags::SQLITE_OPEN_READ_WRITE|OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e|e.to_string())?;
 conn.busy_timeout(std::time::Duration::from_secs(5)).map_err(|e|format!("Could not configure consumables database busy timeout: {e}"))?;
 conn.execute_batch("PRAGMA synchronous=FULL;").map_err(|e|format!("Could not enable full consumables database write durability: {e}"))?;
 Ok(conn)
}
fn require_table(conn:&Connection,name:&str)->Result<(),String>{
 let exists:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",[name],|r|r.get(0)).map_err(|e|e.to_string())?;
 if !exists { return Err(format!("Required legacy table '{name}' does not exist. No schema changes were made.")); } Ok(())
}
pub fn list(path:&Path, primary_path:&Path)->Result<Value,String>{
 let primary_paths=crate::store::DatabasePaths{primary:primary_path.to_path_buf(),consumables:path.to_path_buf()};
 let machines=crate::store::active_printers(&primary_paths)?;
 let primary=Connection::open_with_flags(primary_path,OpenFlags::SQLITE_OPEN_READ_ONLY|OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e|format!("Could not open primary printer database: {e}"))?;
 for machine in machines {
  let current_counter:Option<Option<i64>>=primary.query_row(
   "SELECT total_impressions FROM machine_counters WHERE machine_id=?1 ORDER BY id DESC LIMIT 1",
   [machine.id],
   |row|row.get(0)
  ).optional().map_err(|e|format!("Could not read latest counter for printer {}: {e}",machine.id))?;
  seed(path,machine.id,current_counter.flatten().unwrap_or(0))?;
 }
 let conn=open_existing(path)?; require_table(&conn,"consumables")?;
 let mut stmt=conn.prepare("SELECT machine_id,code,name,category,last_counter,note FROM consumables ORDER BY machine_id,category,code").map_err(|e|e.to_string())?;
 let rows=stmt.query_map([],|r|Ok(json!({"machine_id":r.get::<_,i64>(0)?,"code":r.get::<_,String>(1)?,"name":r.get::<_,String>(2)?,"category":r.get::<_,Option<String>>(3)?,"last_counter":r.get::<_,i64>(4)?,"note":r.get::<_,Option<String>>(5)?}))).map_err(|e|e.to_string())?;
 let values=rows.collect::<Result<Vec<_>,_>>().map_err(|e|e.to_string())?; Ok(Value::Array(values))
}
#[derive(Deserialize)] pub struct SeedRequest { pub machine_id:i64, pub current_counter:i64 }
pub fn seed(path:&Path,machine_id:i64,current_counter:i64)->Result<usize,String>{
 let mut conn=open_existing(path)?; require_table(&conn,"consumables")?;
 let tx=conn.transaction().map_err(|e|e.to_string())?; let mut inserted=0;
 for (code,name,category) in MASTER {
  inserted+=tx.execute("INSERT OR IGNORE INTO consumables(machine_id,code,name,category,last_counter,note) VALUES(?1,?2,?3,?4,?5,'')",params![machine_id,code,name,category,current_counter]).map_err(|e|e.to_string())?;
 }
 tx.commit().map_err(|e|e.to_string())?; Ok(inserted)
}
pub fn update_note(path:&Path,machine_id:i64,code:&str,note:&str)->Result<(),String>{
 let conn=open_existing(path)?; require_table(&conn,"consumables")?;
 let changed=conn.execute("UPDATE consumables SET note=?1 WHERE machine_id=?2 AND code=?3",params![note,machine_id,code]).map_err(|e|e.to_string())?;
 if changed==0 { return Err("Consumable record not found".into()); } Ok(())
}
pub fn reset(path:&Path,machine_id:i64,code:&str,new_counter:i64,note:&str)->Result<(),String>{
 let mut conn=open_existing(path)?; require_table(&conn,"consumables")?; require_table(&conn,"consumable_logs")?;
 let tx=conn.transaction().map_err(|e|e.to_string())?;
 let row:Option<(i64,String)>=tx.query_row("SELECT last_counter,name FROM consumables WHERE machine_id=?1 AND code=?2",params![machine_id,code],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(|e|e.to_string())?;
 let (old,name)=row.ok_or_else(||"Consumable record not found".to_string())?;
 tx.execute("UPDATE consumables SET last_counter=?1,note=?2 WHERE machine_id=?3 AND code=?4",params![new_counter,note,machine_id,code]).map_err(|e|e.to_string())?;
 tx.execute("INSERT INTO consumable_logs(machine_id,code,name,old_counter,new_counter,yield_used,note,ts) VALUES(?1,?2,?3,?4,?5,?6,?7,datetime('now','localtime'))",params![machine_id,code,name,old,new_counter,(new_counter-old).max(0),note]).map_err(|e|e.to_string())?;
 tx.commit().map_err(|e|e.to_string())?; Ok(())
}
pub fn record_action(path:&Path,primary_path:&Path,machine_id:i64,code:&str,action:&str,note:&str)->Result<i64,String>{
 if action!="Replaced"&&action!="Serviced" { return Err("Consumable action must be Replaced or Serviced".into()); }
 let primary=Connection::open_with_flags(primary_path,OpenFlags::SQLITE_OPEN_READ_ONLY|OpenFlags::SQLITE_OPEN_NO_MUTEX)
  .map_err(|e|format!("Could not open primary printer database: {e}"))?;
 let saved_counter:Option<Option<i64>>=primary.query_row(
  "SELECT total_impressions FROM machine_counters WHERE machine_id=?1 ORDER BY id DESC LIMIT 1",
  [machine_id],
  |row|row.get(0)
 ).optional().map_err(|e|format!("Could not read the latest saved printer counter: {e}"))?;
 let current_counter=saved_counter.flatten().ok_or_else(||"No valid saved printer counter is available for this printer. No consumable changes were made.".to_string())?;
 if current_counter<0 { return Err("The latest saved printer counter is invalid. No consumable changes were made.".into()); }
 let mut conn=open_existing(path)?;
 require_table(&conn,"consumables")?;
 require_table(&conn,"consumable_logs")?;
 let tx=conn.transaction().map_err(|e|e.to_string())?;
 let row:Option<(i64,String)>=tx.query_row(
  "SELECT last_counter,name FROM consumables WHERE machine_id=?1 AND code=?2",
  params![machine_id,code],
  |r|Ok((r.get(0)?,r.get(1)?))
 ).optional().map_err(|e|e.to_string())?;
 let (old,name)=row.ok_or_else(||"Consumable record not found".to_string())?;
 tx.execute(
  "UPDATE consumables SET last_counter=?1,note=?2 WHERE machine_id=?3 AND code=?4",
  params![current_counter,note,machine_id,code]
 ).map_err(|e|e.to_string())?;
 let log_note=if note.trim().is_empty(){action.to_string()}else{format!("{action}: {}",note.trim())};
 tx.execute(
  "INSERT INTO consumable_logs(machine_id,code,name,old_counter,new_counter,yield_used,note,ts) VALUES(?1,?2,?3,?4,?5,?6,?7,datetime('now','localtime'))",
  params![machine_id,code,name,old,current_counter,(current_counter-old).max(0),log_note]
 ).map_err(|e|e.to_string())?;
 tx.commit().map_err(|e|e.to_string())?;
 Ok(current_counter)
}
pub fn logs(path:&Path)->Result<Value,String>{
 let conn=open_existing(path)?; require_table(&conn,"consumable_logs")?;
 let mut stmt=conn.prepare("SELECT ts,machine_id,code,name,old_counter,new_counter,yield_used,note FROM consumable_logs ORDER BY id DESC").map_err(|e|e.to_string())?;
 let rows=stmt.query_map([],|r|Ok(json!({"ts":r.get::<_,Option<String>>(0)?,"machine_id":r.get::<_,i64>(1)?,"code":r.get::<_,Option<String>>(2)?,"name":r.get::<_,Option<String>>(3)?,"old_counter":r.get::<_,Option<i64>>(4)?,"new_counter":r.get::<_,Option<i64>>(5)?,"yield_used":r.get::<_,Option<i64>>(6)?,"note":r.get::<_,Option<String>>(7)?}))).map_err(|e|e.to_string())?;
 Ok(Value::Array(rows.collect::<Result<Vec<_>,_>>().map_err(|e|e.to_string())?))
}
