//! Registry of ESPN (sport, league) API path pairs. Adding a sport means one
//! implementor here plus a sport module — nothing else changes.

use scoreboard_espn::basketball::Rules;

use crate::config::EspnConfig;
use crate::error::AppError;

pub trait EspnLeague {
    /// ESPN sport slug, e.g. "baseball".
    fn espn_sport(&self) -> &'static str;
    /// ESPN league slug, e.g. "mlb" or "fifa.world".
    fn espn_league(&self) -> &'static str;
}

pub struct Mlb;

impl EspnLeague for Mlb {
    fn espn_sport(&self) -> &'static str {
        "baseball"
    }
    fn espn_league(&self) -> &'static str {
        "mlb"
    }
}

/// Multi-league basketball (NCAAB.md D1): both leagues share the ESPN sport
/// slug "basketball", one `basketball/` backend module and one wire format.
/// Like every league here it also backs the generic logo route (logo
/// resolution is payload-driven off the scoreboard). The `/basketball/nba/…`
/// paths are frozen: released firmware polls them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BasketballLeague {
    Nba,
    MensCollegeBasketball,
}

impl BasketballLeague {
    pub fn from_path(league: &str) -> Result<Self, AppError> {
        match league {
            "nba" => Ok(Self::Nba),
            "mens-college-basketball" => Ok(Self::MensCollegeBasketball),
            _ => Err(AppError::InvalidLeague {
                league: format!("basketball/{league}"),
                valid: VALID_LEAGUES,
            }),
        }
    }

    /// The extractor's per-league properties (NCAAB.md D2), resolved here,
    /// once: the extraction itself never asks which league it reads.
    pub fn rules(self) -> Rules {
        match self {
            Self::Nba => Rules::NBA,
            Self::MensCollegeBasketball => Rules::MENS_COLLEGE,
        }
    }
}

impl EspnLeague for BasketballLeague {
    fn espn_sport(&self) -> &'static str {
        "basketball"
    }
    fn espn_league(&self) -> &'static str {
        match self {
            Self::Nba => "nba",
            Self::MensCollegeBasketball => "mens-college-basketball",
        }
    }
}

/// NHL league marker. Backs the hockey games endpoints and, like every league
/// here, the payload-resolved logo route. Hockey's only league (NHL.md D5): a
/// second one would make this an enum like `FootballLeague`.
pub struct Nhl;

impl EspnLeague for Nhl {
    fn espn_sport(&self) -> &'static str {
        "hockey"
    }
    fn espn_league(&self) -> &'static str {
        "nhl"
    }
}

/// Multi-league football sport: both leagues share the ESPN sport slug
/// "football" and one `football/` backend module.
#[derive(Clone, Copy)]
pub enum FootballLeague {
    Nfl,
    CollegeFootball,
}

impl FootballLeague {
    pub fn from_path(league: &str) -> Result<Self, AppError> {
        match league {
            "nfl" => Ok(Self::Nfl),
            "college-football" => Ok(Self::CollegeFootball),
            _ => Err(AppError::InvalidLeague {
                league: format!("football/{league}"),
                valid: VALID_LEAGUES,
            }),
        }
    }

    /// College football carries AP/Coaches poll ranks (the pregame rank line);
    /// the pros do not.
    pub fn is_college(self) -> bool {
        matches!(self, Self::CollegeFootball)
    }
}

impl EspnLeague for FootballLeague {
    fn espn_sport(&self) -> &'static str {
        "football"
    }
    fn espn_league(&self) -> &'static str {
        match self {
            Self::Nfl => "nfl",
            Self::CollegeFootball => "college-football",
        }
    }
}

#[derive(Clone, Copy)]
pub enum SoccerLeague {
    FifaWorld,
    Usa1,
    Eng1,
    Mex1,
}

impl SoccerLeague {
    pub fn from_path(league: &str) -> Result<Self, AppError> {
        match league {
            "fifa.world" => Ok(Self::FifaWorld),
            "usa.1" => Ok(Self::Usa1),
            "eng.1" => Ok(Self::Eng1),
            "mex.1" => Ok(Self::Mex1),
            _ => Err(AppError::InvalidLeague {
                league: format!("soccer/{league}"),
                valid: VALID_LEAGUES,
            }),
        }
    }
}

impl EspnLeague for SoccerLeague {
    fn espn_sport(&self) -> &'static str {
        "soccer"
    }
    fn espn_league(&self) -> &'static str {
        match self {
            Self::FifaWorld => "fifa.world",
            Self::Usa1 => "usa.1",
            Self::Eng1 => "eng.1",
            Self::Mex1 => "mex.1",
        }
    }
}

/// Leagues addressable via `/{sport}/{league}/...` path segments.
const VALID_LEAGUES: &str = "baseball/mlb, basketball/{nba, mens-college-basketball}, football/{nfl, college-football}, hockey/nhl, soccer/{fifa.world, usa.1, eng.1, mex.1}";

pub enum AnyLeague {
    Mlb,
    Basketball(BasketballLeague),
    Nhl,
    Football(FootballLeague),
    Soccer(SoccerLeague),
}

impl AnyLeague {
    pub fn from_path(sport: &str, league: &str) -> Result<Self, AppError> {
        match (sport, league) {
            ("baseball", "mlb") => Ok(Self::Mlb),
            ("hockey", "nhl") => Ok(Self::Nhl),
            // Like football and soccer below, the league reports its own
            // error against the unified VALID_LEAGUES list.
            ("basketball", lg) => BasketballLeague::from_path(lg).map(Self::Basketball),
            // FootballLeague::from_path already reports its error against the
            // unified VALID_LEAGUES list, prefixed with the football segment.
            ("football", lg) => FootballLeague::from_path(lg).map(Self::Football),
            // SoccerLeague::from_path already reports its error against the
            // unified VALID_LEAGUES list, prefixed with the soccer segment.
            ("soccer", lg) => SoccerLeague::from_path(lg).map(Self::Soccer),
            _ => Err(AppError::InvalidLeague {
                league: format!("{sport}/{league}"),
                valid: VALID_LEAGUES,
            }),
        }
    }
}

impl EspnLeague for AnyLeague {
    fn espn_sport(&self) -> &'static str {
        match self {
            Self::Mlb => Mlb.espn_sport(),
            Self::Basketball(league) => league.espn_sport(),
            Self::Nhl => Nhl.espn_sport(),
            Self::Football(league) => league.espn_sport(),
            Self::Soccer(league) => league.espn_sport(),
        }
    }
    fn espn_league(&self) -> &'static str {
        match self {
            Self::Mlb => Mlb.espn_league(),
            Self::Basketball(league) => league.espn_league(),
            Self::Nhl => Nhl.espn_league(),
            Self::Football(league) => league.espn_league(),
            Self::Soccer(league) => league.espn_league(),
        }
    }
}

/// Scoreboard URL for one league on ESPN's site API.
pub fn scoreboard_url(config: &EspnConfig, league: &impl EspnLeague) -> String {
    format!(
        "{}/{}/{}/scoreboard",
        config.base_url,
        league.espn_sport(),
        league.espn_league()
    )
}

/// Per-event summary URL (rich data: commentary, key events, boxscore).
pub fn summary_url(config: &EspnConfig, league: &impl EspnLeague, event_id: &str) -> String {
    format!(
        "{}/{}/{}/summary?event={}",
        config.base_url,
        league.espn_sport(),
        league.espn_league(),
        event_id
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_league_resolves_every_known_sport_and_league() {
        assert!(matches!(
            AnyLeague::from_path("baseball", "mlb"),
            Ok(AnyLeague::Mlb)
        ));
        assert!(matches!(
            AnyLeague::from_path("basketball", "nba"),
            Ok(AnyLeague::Basketball(BasketballLeague::Nba))
        ));
        assert!(matches!(
            AnyLeague::from_path("basketball", "mens-college-basketball"),
            Ok(AnyLeague::Basketball(
                BasketballLeague::MensCollegeBasketball
            ))
        ));
        assert!(matches!(
            AnyLeague::from_path("hockey", "nhl"),
            Ok(AnyLeague::Nhl)
        ));
        assert!(matches!(
            AnyLeague::from_path("football", "nfl"),
            Ok(AnyLeague::Football(FootballLeague::Nfl))
        ));
        assert!(matches!(
            AnyLeague::from_path("football", "college-football"),
            Ok(AnyLeague::Football(FootballLeague::CollegeFootball))
        ));
        assert!(matches!(
            AnyLeague::from_path("soccer", "usa.1"),
            Ok(AnyLeague::Soccer(SoccerLeague::Usa1))
        ));
    }

    #[test]
    fn football_leagues_map_to_the_shared_football_sport_slug() {
        assert_eq!(FootballLeague::Nfl.espn_sport(), "football");
        assert_eq!(FootballLeague::CollegeFootball.espn_sport(), "football");
        assert_eq!(FootballLeague::Nfl.espn_league(), "nfl");
        assert_eq!(
            FootballLeague::CollegeFootball.espn_league(),
            "college-football"
        );
        assert!(FootballLeague::CollegeFootball.is_college());
        assert!(!FootballLeague::Nfl.is_college());
    }

    /// The NBA keeps its frozen path segment (released firmware polls
    /// `/basketball/nba/…`), college takes ESPN's slug, and each league
    /// brings its own extraction rules.
    #[test]
    fn basketball_leagues_map_to_the_shared_basketball_sport_slug() {
        use BasketballLeague::{MensCollegeBasketball, Nba};
        assert_eq!(Nba.espn_sport(), "basketball");
        assert_eq!(MensCollegeBasketball.espn_sport(), "basketball");
        assert_eq!(Nba.espn_league(), "nba");
        assert_eq!(
            MensCollegeBasketball.espn_league(),
            "mens-college-basketball"
        );
        for league in [Nba, MensCollegeBasketball] {
            assert_eq!(
                BasketballLeague::from_path(league.espn_league()).ok(),
                Some(league)
            );
        }
        assert_eq!(Nba.rules(), Rules::NBA);
        assert_eq!(MensCollegeBasketball.rules(), Rules::MENS_COLLEGE);
    }

    /// Both an unknown sport and an unknown soccer league report the same
    /// unified `VALID_LEAGUES` list (the previously-divergent error strings).
    #[test]
    fn invalid_pairs_share_the_unified_valid_leagues_string() {
        let check = |sport: &str, league: &str, expected_label: &str| match AnyLeague::from_path(
            sport, league,
        ) {
            Err(AppError::InvalidLeague { league, valid }) => {
                assert_eq!(valid, VALID_LEAGUES);
                assert_eq!(league, expected_label);
            }
            _ => panic!("{sport}/{league} must be InvalidLeague"),
        };
        check("lacrosse", "pll", "lacrosse/pll");
        check("football", "xfl", "football/xfl");
        check("basketball", "wnba", "basketball/wnba");
        check("soccer", "eng.99", "soccer/eng.99");
    }
}
