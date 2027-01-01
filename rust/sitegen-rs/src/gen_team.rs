//! GitHub contributor team page generator.
//! Port of `tools/sitegen/gen_team.go`.

use reqwest::blocking::Client;
use serde::Deserialize;
use std::collections::HashMap;
use std::env;
use std::time::Duration;

const OWNER_LOGIN: &str = "luqman-v1";
const TEAM_PATH: &str = "wiki/team.md";

#[derive(Debug, Deserialize, Clone)]
struct Contributor {
    login: String,
    contributions: i32,
    avatar_url: String,
    #[serde(rename = "type")]
    #[allow(dead_code)]
    r#type: String,
    html_url: String,
}

#[derive(Debug, Deserialize)]
struct GhUser {
    name: String,
    #[serde(rename = "type")]
    #[allow(dead_code)]
    r#type: String,
}

struct GhClient {
    client: Client,
    token: Option<String>,
}

impl GhClient {
    fn new() -> Self {
        GhClient {
            client: Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap(),
            token: env::var("GITHUB_TOKEN").ok(),
        }
    }

    fn fetch_contributors(
        &self,
        repo: &str,
    ) -> Result<Vec<Contributor>, Box<dyn std::error::Error + Send + Sync>> {
        let mut out = Vec::new();
        for page in 1.. {
            let url = format!(
                "https://api.github.com/repos/{}/contributors?per_page=100&page={}",
                repo, page
            );
            let mut req = self
                .client
                .get(&url)
                .header("Accept", "application/vnd.github+json")
                .header("X-GitHub-Api-Version", "2022-11-28");
            if let Some(ref token) = self.token {
                req = req.header("Authorization", format!("Bearer {}", token));
            }
            let resp: Vec<Contributor> = req.send()?.error_for_status()?.json()?;
            let len = resp.len();
            out.extend(resp);
            if len < 100 {
                break;
            }
        }
        Ok(out)
    }

    fn fetch_name(&self, login: &str) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        let mut req = self
            .client
            .get(format!("https://api.github.com/users/{}", login))
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(ref token) = self.token {
            req = req.header("Authorization", format!("Bearer {}", token));
        }
        let resp: GhUser = req.send()?.error_for_status()?.json()?;
        if resp.name.is_empty() {
            Ok(login.to_string())
        } else {
            Ok(resp.name)
        }
    }
}

const OWNER_CARD: &str = r#"  <div class="contrib-card owner">
    <img src="%s&s=400" alt="%s" loading="lazy" decoding="async" width="88" height="88" />
    <div>
      <p class="contrib-name"><a href="https://github.com/luqman-v1">%s</a></p>
      <p class="contrib-login">@luqman-v1</p>
      <p class="contrib-count">%s</p>
      <p class="contrib-count">%d commits · repository owner</p>
    </div>
  </div>
"#;

pub fn generate_team(repo: &str) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let client = GhClient::new();

    let contributors = client.fetch_contributors(repo)?;
    if contributors.is_empty() {
        return Err(
            "the contributors API returned no one; refusing to write an empty roster".into(),
        );
    }

    let mut bots = Vec::new();
    let mut people = Vec::new();
    let mut owner: Option<Contributor> = None;
    for c in contributors {
        if c.r#type == "Bot" {
            bots.push(c.login);
            continue;
        }
        if c.login == OWNER_LOGIN {
            owner = Some(c);
            continue;
        }
        people.push(c);
    }
    let owner = owner.ok_or_else(|| {
        format!(
            "the contributors API did not report the owner ({}); refusing to write a page without one",
            OWNER_LOGIN
        )
    })?;

    people.sort_by(|a, b| {
        if a.contributions != b.contributions {
            b.contributions.cmp(&a.contributions)
        } else {
            a.login.cmp(&b.login)
        }
    });
    bots.sort();

    let mut names = HashMap::new();
    let mut all_people = people.clone();
    all_people.push(owner.clone());
    for p in &all_people {
        let name = match client.fetch_name(&p.login) {
            Ok(n) => n,
            Err(_) => p.login.clone(),
        };
        names.insert(p.login.clone(), name);
    }

    let mut b = String::from("\n");
    let owner_card = OWNER_CARD
        .replace("%s", &owner.avatar_url)
        .replacen("%s", names.get(&owner.login).unwrap_or(&owner.login), 1)
        .replacen("%s", names.get(&owner.login).unwrap_or(&owner.login), 1)
        .replace("%d", &owner.contributions.to_string());
    b.push_str(&owner_card);
    b.push('\n');
    for p in &people {
        b.push_str(&card(p, names.get(&p.login).unwrap_or(&p.login)));
        b.push('\n');
    }
    let generated = b;

    let raw =
        std::fs::read_to_string(TEAM_PATH).map_err(|e| format!("read {}: {}", TEAM_PATH, e))?;
    let src = raw;

    let marker = r#"<div class="contrib-grid">"#;
    let head_end = src.find(marker).ok_or_else(|| {
        format!(
            "{}: could not find the grid's opening div; the page's shape changed and this generator needs updating",
            TEAM_PATH
        )
    })?;
    let head = format!("{}{}", &src[..head_end + marker.len()], "\n");

    let mut tail = String::from("\n## Not listed\n\n");
    if !bots.is_empty() {
        let list: Vec<String> = bots.iter().map(|b| format!("`{}`", b)).collect();
        if bots.len() > 1 {
            tail.push_str(&list.join(", "));
            tail.push_str(
                " appear in the repository's commit history. The GitHub API reports those accounts' type as `Bot`: they compress images and keep the dependency graph current, and are not people, so they are not listed among the contributors.\n",
            );
        } else {
            tail.push_str(&list.join(", "));
            tail.push_str(
                " appears in the repository's commit history. The GitHub API reports that account's type as `Bot`: it compresses images and keeps the dependency graph current, and is not a person, so it is not listed among the contributors.\n",
            );
        }
    } else {
        tail.push_str("No bot accounts appear in the commit history.\n");
    }

    let out = format!("{}{}\n  </div>\n\n{}", head, generated, tail);
    if out == src {
        return Ok(());
    }
    std::fs::write(TEAM_PATH, out).map_err(|e| format!("write {}: {}", TEAM_PATH, e))?;
    println!(
        "team.md regenerated: {} contributors, {} bot(s) excluded",
        people.len(),
        bots.len()
    );
    Ok(())
}

fn card(c: &Contributor, name: &str) -> String {
    let mut b = String::new();
    b.push_str("  <div class=\"contrib-card\">\n");
    b.push_str(&format!(
        "    <img src=\"{}&s=200\" alt=\"{}\" loading=\"lazy\" decoding=\"async\" width=\"64\" height=\"64\" />\n",
        c.avatar_url, name
    ));
    b.push_str(&format!(
        "    <p class=\"contrib-name\"><a href=\"{}\">{}</a></p>\n",
        c.html_url, name
    ));
    b.push_str(&format!(
        "    <p class=\"contrib-login\">@{}</p>\n",
        c.login
    ));
    let count = if c.contributions != 1 {
        "commits"
    } else {
        "commit"
    };
    b.push_str(&format!(
        "    <p class=\"contrib-count\">{d} {c}</p>\n",
        d = c.contributions,
        c = count
    ));
    b.push_str("  </div>\n");
    b
}
