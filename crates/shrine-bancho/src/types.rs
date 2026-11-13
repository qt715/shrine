use crate::{Reader, Result, Writer};

/// Login reply codes sent in place of a user id.
pub mod login_reply {
    pub const AUTHENTICATION_FAILED: i32 = -1;
    pub const OLD_CLIENT: i32 = -2;
    pub const BANNED: i32 = -3;
    pub const ERROR: i32 = -5;
    pub const REQUIRES_VERIFICATION: i32 = -8;
}

/// Bancho privilege bits as understood by the client (not server roles).
pub mod client_privileges {
    pub const PLAYER: i32 = 1;
    pub const MODERATOR: i32 = 2;
    pub const SUPPORTER: i32 = 4;
    pub const OWNER: i32 = 8;
    pub const DEVELOPER: i32 = 16;
    pub const TOURNAMENT: i32 = 32;
}

/// Client status (`action`) values from `ChangeAction`.
pub mod action {
    pub const IDLE: u8 = 0;
    pub const AFK: u8 = 1;
    pub const PLAYING: u8 = 2;
    pub const EDITING: u8 = 3;
    pub const MODDING: u8 = 4;
    pub const MULTIPLAYER: u8 = 5;
    pub const WATCHING: u8 = 6;
    pub const UNKNOWN: u8 = 7;
    pub const TESTING: u8 = 8;
    pub const SUBMITTING: u8 = 9;
    pub const PAUSED: u8 = 10;
    pub const LOBBY: u8 = 11;
    pub const MULTIPLAYING: u8 = 12;
    pub const OSU_DIRECT: u8 = 13;
}

/// A chat message (`bancho Message`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Message {
    pub sender: String,
    pub text: String,
    pub recipient: String,
    pub sender_id: i32,
}

impl Message {
    pub fn read(r: &mut Reader) -> Result<Self> {
        Ok(Self { sender: r.string()?, text: r.string()?, recipient: r.string()?, sender_id: r.i32()? })
    }

    pub fn write(&self, w: &mut Writer) {
        w.string(&self.sender).string(&self.text).string(&self.recipient).i32(self.sender_id);
    }
}

/// Payload of `ChangeAction`: what the user is currently doing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Status {
    pub action: u8,
    pub info_text: String,
    pub map_md5: String,
    pub mods: u32,
    pub mode: u8,
    pub map_id: i32,
}

impl Status {
    pub fn read(r: &mut Reader) -> Result<Self> {
        Ok(Self { action: r.u8()?, info_text: r.string()?, map_md5: r.string()?, mods: r.u32()?, mode: r.u8()?, map_id: r.i32()? })
    }
}

pub mod slot_status {
    pub const OPEN: u8 = 1;
    pub const LOCKED: u8 = 2;
    pub const NOT_READY: u8 = 4;
    pub const READY: u8 = 8;
    pub const NO_MAP: u8 = 16;
    pub const PLAYING: u8 = 32;
    pub const COMPLETE: u8 = 64;
    pub const QUIT: u8 = 128;
    /// Any status that means a user occupies the slot.
    pub const HAS_PLAYER: u8 = NOT_READY | READY | NO_MAP | PLAYING | COMPLETE;
}

pub mod team {
    pub const NEUTRAL: u8 = 0;
    pub const BLUE: u8 = 1;
    pub const RED: u8 = 2;
}

pub mod team_type {
    pub const HEAD_TO_HEAD: u8 = 0;
    pub const TAG_COOP: u8 = 1;
    pub const TEAM_VS: u8 = 2;
    pub const TAG_TEAM_VS: u8 = 3;
}

pub const MATCH_SLOTS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Slot {
    pub status: u8,
    pub team: u8,
    pub user_id: i32,
    pub mods: i32,
}

impl Slot {
    pub fn has_player(&self) -> bool {
        self.status & slot_status::HAS_PLAYER != 0
    }
}

/// Wire representation of a multiplayer match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchData {
    pub id: i16,
    pub in_progress: bool,
    pub mods: i32,
    pub name: String,
    pub password: String,
    pub map_name: String,
    pub map_id: i32,
    pub map_md5: String,
    pub slots: [Slot; MATCH_SLOTS],
    pub host_id: i32,
    pub mode: u8,
    pub win_condition: u8,
    pub team_type: u8,
    pub freemods: bool,
    pub seed: i32,
}

impl Default for MatchData {
    fn default() -> Self {
        Self {
            id: 0,
            in_progress: false,
            mods: 0,
            name: String::new(),
            password: String::new(),
            map_name: String::new(),
            map_id: 0,
            map_md5: String::new(),
            slots: [Slot { status: slot_status::OPEN, ..Slot::default() }; MATCH_SLOTS],
            host_id: 0,
            mode: 0,
            win_condition: 0,
            team_type: 0,
            freemods: false,
            seed: 0,
        }
    }
}

impl MatchData {
    pub fn read(r: &mut Reader) -> Result<Self> {
        let id = r.i16()?;
        let in_progress = r.bool()?;
        let _powerplay = r.u8()?;
        let mods = r.i32()?;
        let name = r.string()?;
        let password = r.string()?;
        let map_name = r.string()?;
        let map_id = r.i32()?;
        let map_md5 = r.string()?;
        let mut slots = [Slot::default(); MATCH_SLOTS];
        for slot in &mut slots {
            slot.status = r.u8()?;
        }
        for slot in &mut slots {
            slot.team = r.u8()?;
        }
        for slot in &mut slots {
            if slot.has_player() {
                slot.user_id = r.i32()?;
            }
        }
        let host_id = r.i32()?;
        let mode = r.u8()?;
        let win_condition = r.u8()?;
        let team_type = r.u8()?;
        let freemods = r.bool()?;
        if freemods {
            for slot in &mut slots {
                slot.mods = r.i32()?;
            }
        }
        let seed = r.i32()?;
        Ok(Self {
            id,
            in_progress,
            mods,
            name,
            password,
            map_name,
            map_id,
            map_md5,
            slots,
            host_id,
            mode,
            win_condition,
            team_type,
            freemods,
            seed,
        })
    }

    /// Serialises the match. `include_password` controls whether the real
    /// password is sent; outsiders only learn that one exists.
    pub fn write(&self, w: &mut Writer, include_password: bool) {
        w.i16(self.id).bool(self.in_progress).u8(0).i32(self.mods).string(&self.name);
        match (self.password.is_empty(), include_password) {
            (true, _) => w.string(""),
            (false, true) => w.string(&self.password),
            // A non-empty placeholder makes the client show the lock icon.
            (false, false) => w.string(" "),
        };
        w.string(&self.map_name).i32(self.map_id).string(&self.map_md5);
        for slot in &self.slots {
            w.u8(slot.status);
        }
        for slot in &self.slots {
            w.u8(slot.team);
        }
        for slot in &self.slots {
            if slot.has_player() {
                w.i32(slot.user_id);
            }
        }
        w.i32(self.host_id).u8(self.mode).u8(self.win_condition).u8(self.team_type).bool(self.freemods);
        if self.freemods {
            for slot in &self.slots {
                w.i32(slot.mods);
            }
        }
        w.i32(self.seed);
    }
}

/// Offset of the slot id byte inside a `ScoreFrame` (after the `i32` time).
pub const SCORE_FRAME_SLOT_OFFSET: usize = 4;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_roundtrip_with_players_and_freemods() {
        let mut m = MatchData {
            id: 3,
            name: "shrine lobby".into(),
            password: "pw".into(),
            map_id: 75,
            freemods: true,
            seed: 42,
            ..Default::default()
        };
        m.slots[0] = Slot { status: slot_status::NOT_READY, team: team::RED, user_id: 1001, mods: 8 };
        m.slots[5] = Slot { status: slot_status::LOCKED, ..Slot::default() };
        m.host_id = 1001;
        let mut w = Writer::new();
        m.write(&mut w, true);
        let bytes = w.into_bytes();
        let back = MatchData::read(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn hidden_password_is_placeholder() {
        let m = MatchData { password: "secret".into(), ..Default::default() };
        let mut w = Writer::new();
        m.write(&mut w, false);
        let back = MatchData::read(&mut Reader::new(&w.into_bytes())).unwrap();
        assert_eq!(back.password, " ");
    }
}
