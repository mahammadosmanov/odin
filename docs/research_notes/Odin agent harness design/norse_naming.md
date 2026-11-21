# Norse names for "Odin" agent harness components: meanings and name conflicts

Date of all checks: 2026-11-22. Star counts and crate data are values on that date.

## Q1. What is the attested meaning or role of each name?

### Takeaway
Wikipedia gives a clear, sourced meaning for every name on the list. All are directly connected with Odin or his cosmos.

### Cited Findings

| Name | Attested meaning or role | Source |
|---|---|---|
| Odin (Óðinn) | Norse god. Sources show him as head of the pantheon, with a spear and a ring. Proto-Germanic *Wōðanaz*: "lord of frenzy" or "leader of the possessed". | https://en.wikipedia.org/wiki/Odin |
| Huginn and Muninn | Two ravens of Odin. They fly around the world and bring him information. Lead gloss: roughly "mind and will". | https://en.wikipedia.org/wiki/Huginn_and_Muninn |
| Huginn (etymology) | From Old Norse *hugr*: "thought, perception, comprehension, awareness…". | https://en.wikipedia.org/wiki/Huginn_and_Muninn#Etymology |
| Muninn (etymology) | From Old Norse *munr*: "affection, intent and will"; range includes "curiosity, interest, memory, prediction". Cognate: Old English *gemynd* ("memory, mind"). | https://en.wikipedia.org/wiki/Huginn_and_Muninn#Etymology |
| Hliðskjálf | "The high seat with an expansive view". Lets Odin see into all realms and listen to them. | https://en.wikipedia.org/wiki/Hlidskjalf |
| Valaskjálf | "The Shelf of the Slain". A hall of Odin, roofed with pure silver. It holds the high seat Hliðskjálf, from which Odin watches over the entire universe. | https://en.wikipedia.org/wiki/Valaskj%C3%A1lf |
| Mímir | Being known for knowledge and wisdom. Beheaded in the Æsir–Vanir war. Odin carries the head; it recites secret knowledge and counsels him. | https://en.wikipedia.org/wiki/M%C3%ADmir |
| Mímisbrunnr | "Mímir's wellspring", below a root of Yggdrasil. Its water contains much wisdom. Odin gave one eye for a drink (Prose Edda). | https://en.wikipedia.org/wiki/M%C3%ADmisbrunnr |
| Sleipnir | "Slippy" or "the slipper". Eight-legged horse ridden by Odin; "the best of all horses". | https://en.wikipedia.org/wiki/Sleipnir |
| Gungnir | "The rocker, the swaying one". Odin's spear. Always hits the target, whatever the skill of the attacker. | https://en.wikipedia.org/wiki/Gungnir |
| Draupnir | "The dripper". Odin's gold ring. Every ninth night, eight new rings of the same size and weight "drip" from it. | https://en.wikipedia.org/wiki/Draupnir |
| Bifröst | Burning bridge between Midgard (Earth) and Asgard. Also called Ásbrú ("bridge of the gods"). Heimdall guards it. | https://en.wikipedia.org/wiki/Bifr%C3%B6st |
| Heimdallr | God, son of Odin. Keeps watch for invaders and for Ragnarök where Bifröst meets the sky. Has foreknowledge and keen sight and hearing. Owns Gjallarhorn. | https://en.wikipedia.org/wiki/Heimdall |
| Gjallarhorn | "Hollering horn" or "the loud sounding horn". Horn of Heimdallr and Mímir. Its sound will announce the start of Ragnarök, heard in all corners of the world. | https://en.wikipedia.org/wiki/Gjallarhorn |
| Yggdrasil | Immense central sacred tree (an ash). "Around it exists all else, including the Nine Worlds." Three roots go to the wells Urðarbrunnr, Hvergelmir and Mímisbrunnr. The gods meet there daily. | https://en.wikipedia.org/wiki/Yggdrasil |
| Ratatoskr | "Drill-tooth" or "bore-tooth". Squirrel that runs up and down Yggdrasil to carry messages between the eagles at the top and the dragon Níðhöggr below. | https://en.wikipedia.org/wiki/Ratatoskr |
| Norns | Deities that shape human destinies. Often three: Urðr, Verðandi, Skuld. They weave the threads of fate and tend Yggdrasil. | https://en.wikipedia.org/wiki/Norns |
| Urðr | "Fate". Attested in Völuspá stanza 20 and Gylfaginning. The three Norns represent past (Urðr), present (Verðandi) and future (Skuld). | https://en.wikipedia.org/wiki/Ur%C3%B0r |
| Verðandi | Possibly "happening" or "present". | https://en.wikipedia.org/wiki/Ver%C3%B0andi |
| Skuld | "Debt" or "obligation" (same root as English "should"). Also appears as a valkyrie in at least two poems. | https://en.wikipedia.org/wiki/Skuld |
| Valhalla | "Hall of the Slain". Majestic hall in Asgard, "presided over by the god Odin". | https://en.wikipedia.org/wiki/Valhalla |
| Einherjar | "Army of one", "those who fight alone". Warriors who died in battle; valkyries bring them to Valhalla. They prepare daily for Ragnarök. | https://en.wikipedia.org/wiki/Einherjar |
| Valkyries | "Chooser of the slain". Female figures who guide souls of the dead to Valhalla and bring mead to the einherjar. | https://en.wikipedia.org/wiki/Valkyrie |
| Odin wins the runes (Rúnatal) | Rúnatal (Hávamál stanzas 139–146) is "an account of how Odin won the runes". The victim hangs on a "windy tree" (often identified with Yggdrasil), is wounded by a spear: "the sacrifice of a god to himself". | https://en.wikipedia.org/wiki/H%C3%A1vam%C3%A1l |
| Hávamál | "Words of Hávi [the High One]". Mostly gnomic poem: advice for living, proper conduct and wisdom. Verses attributed to Odin. Contains Rúnatal and Ljóðatal (a list of magic chants). | https://en.wikipedia.org/wiki/H%C3%A1vam%C3%A1l |
| Geri and Freki | Roughly "Greed" and "Glutton". Two wolves that go with Odin. | https://en.wikipedia.org/wiki/Geri_and_Freki |

### Inferences
Suggested component roles. These are design suggestions derived from the meanings above, not facts:
- Huginn ("thought") = planner or reasoning loop. Muninn (range includes "memory") = memory or context store.
- Hliðskjálf (seat that sees all realms) = observability or trace viewer. Valaskjálf (hall that holds it) = UI shell.
- Mímir or Mímisbrunnr (counsel; well of wisdom) = knowledge or retrieval index.
- Sleipnir (Odin's horse) = runtime or executor. Gungnir (always hits target) = tool-call dispatcher.
- Draupnir (ring that multiplies) = sub-agent spawner or fork/checkpoint system.
- Heimdallr (watchman) = permission guard or sandbox. Gjallarhorn (warning horn) = alerts or kill switch.
- Yggdrasil (tree that holds all worlds) = workspace or session tree. Ratatoskr (messenger) = message bus or IPC.
- Norns = scheduler: Urðr (past) = event log, Verðandi (present) = current state, Skuld ("debt", future) = pending task queue.
- Einherjar = worker-agent pool. Valkyries ("choosers") = selector or judge. Valhalla = archive of finished sessions.
- Hávamál (rules of conduct) = policy or rules file. Runes (Rúnatal) = skills library. Geri and Freki ("Greed", "Glutton") = token or cost budget monitors.

### Gaps
- Primary texts not checked. sacred-texts.com (Bellows translation) returned HTTP 403 to both a script and WebFetch. All rows rest on Wikipedia, which cites the Poetic Edda and Prose Edda.
- Britannica not checked.
- Glosses differ between articles. Skuld: "debt or obligation" (https://en.wikipedia.org/wiki/Skuld) vs. "possibly debt or future" (https://en.wikipedia.org/wiki/Ur%C3%B0r). Einherjar: "army of one" (https://en.wikipedia.org/wiki/Einherjar) vs. "single fighters or once fighters" (https://en.wikipedia.org/wiki/Valkyrie).
- The popular gloss "thought and memory" for Huginn and Muninn is not the Wikipedia lead gloss ("mind and will"). The etymology section supports "thought" and lists "memory" in the range of *munr* (https://en.wikipedia.org/wiki/Huginn_and_Muninn#Etymology).

## Q2. Which well-known software already uses "Odin" or these names?

### Takeaway
"Odin" itself collides with the Odin programming language, the Odin AI agent platform and a PHP LLM agent framework. Bifröst, Huginn, Mímir and Muninn collide with projects in the AI-agent or developer-tool space.

### Cited Findings
Method: GitHub search `<name> in:name`, sorted by stars, top 4 per name, plus web search for "Odin AI agent".

| Name | Project | What it is (per source) | Size | AI-agent / dev-tool? | Source |
|---|---|---|---|---|---|
| Odin | odin-lang/Odin | "Odin Programming Language" | 12,389 stars | Dev tool | https://github.com/odin-lang/Odin |
| Odin | Odin AI (One Realm, Inc.) | "AI Workforce Platform for Modern Enterprises"; "Build specialized agents for every workflow" | Commercial | AI agents | https://getodin.ai/ |
| Odin | hyperf/odin | PHP LLM framework with "Built-in Agent framework" and MCP. README says the name comes from Odin and his ravens Huginn and Muninn ("thought" and "memory"). | 49 stars; 8,309 Packagist downloads | AI agents | https://github.com/hyperf/odin ; https://packagist.org/packages/hyperf/odin |
| Odin | OutlineDriven/odin-claude-plugin | "Outline-Driven Development for Claude Code - 46 agents, 25+ skills…" | 40 stars | AI coding agents | https://github.com/OutlineDriven/odin-claude-plugin |
| Odin | OutlineDriven/odin-codex-plugin | Plugin for Codex CLI: "methodology + skills + agents" | 14 stars | AI coding agents | https://github.com/OutlineDriven/odin-codex-plugin |
| Odin | madanlalit/odin; Doom666/Odin_Agent | AI computer-automation agent for macOS; autonomous conversational AI agent (last push 2023-09-08) | 1 and 10 stars | AI agents | https://github.com/madanlalit/odin ; https://github.com/Doom666/Odin_Agent |
| Odin | Samsung Odin | Samsung internal utility to flash firmware to Samsung devices | Proprietary | Device tool | https://en.wikipedia.org/wiki/Odin_(firmware_flashing_software) |
| Odin | Odin (code conversion software) | Runs Windows programs on OS/2 | Legacy | No | https://en.wikipedia.org/wiki/Odin_(disambiguation) |
| Odin | TeamSirenix/odin-serializer | .NET serializer for Unity | 1,908 stars | Dev tool | https://github.com/TeamSirenix/odin-serializer |
| Huginn | huginn/huginn | "Create agents that monitor and act on your behalf." | 50,604 stars | Agent automation | https://github.com/huginn/huginn |
| Muninn | scrypster/muninndb | "The cognitive database"; "Memories evolve on their own. MCP-native." | 336 stars | AI memory / MCP | https://github.com/scrypster/muninndb |
| Muninn | GuilHartt/muninn | "Fast archetype-based ECS for Odin" (Odin language) | 57 stars | Dev library | https://github.com/GuilHartt/muninn |
| Mímir | grafana/mimir | Long-term storage for Prometheus | 5,284 stars | Dev/ops tool | https://github.com/grafana/mimir |
| Mímir | quonic/mimir | "A terminal-native, repository-aware AI coding agent for Ollama, written in Odin." | 3 stars | AI coding agent | https://github.com/quonic/mimir |
| Mímir | skygazer42/MimirQ | Enterprise RAG knowledge base | 614 stars | AI / RAG | https://github.com/skygazer42/MimirQ |
| Bifröst | maximhq/bifrost | "AI gateway that works as your LLM gateway, MCP gateway and agent gateway" | 9,945 stars | AI agents | https://github.com/maximhq/bifrost |
| Bifröst | brokercap/Bifrost; zacharee/Bifrost | MySQL/Kafka sync middleware; Samsung firmware downloader | 2,090 and 1,691 stars | Data / device tool | https://github.com/brokercap/Bifrost ; https://github.com/zacharee/Bifrost |
| Heimdallr | linuxserver/Heimdall; gojek/heimdall; Benjamin-Dobell/Heimdall | App dashboard; "enhanced HTTP client for Go"; Samsung firmware flasher | 9,421; 2,775; 3,149 stars | Dev tools | https://github.com/linuxserver/Heimdall ; https://github.com/gojek/heimdall ; https://github.com/Benjamin-Dobell/Heimdall |
| Yggdrasil | yggdrasil-network/yggdrasil-go; google/yggdrasil-decision-forests | Encrypted IPv6 overlay network; decision-forest ML library | 5,590 and 680 stars | Network / ML | https://github.com/yggdrasil-network/yggdrasil-go ; https://github.com/google/yggdrasil-decision-forests |
| Valhalla | valhalla/valhalla; openjdk/valhalla | Routing engine for OpenStreetMap; OpenJDK project | 6,475 and 729 stars | Maps / JVM dev | https://github.com/valhalla/valhalla ; https://github.com/openjdk/valhalla |
| Valkyrie | ComposeGears/Valkyrie | SVG/XML to Compose plugin for IntelliJ / Android Studio | 908 stars | Dev tool | https://github.com/ComposeGears/Valkyrie |
| Sleipnir | railsware/Sleipnir | BDD framework for Swift (last push 2016-04-04) | 832 stars | Dev tool (inactive) | https://github.com/railsware/Sleipnir |
| Skuld | hackirby/skuld | "Next-Gen Stealer written in Go. Stealing from Discord, Chromium-Based & Firefox-Based Browsers, Crypto Wallet…" | 489 stars | Stealer tool (self-described) | https://github.com/hackirby/skuld |
| Norns | monome/norns | "norns is many sound instruments." | 745 stars | Music | https://github.com/monome/norns |
| Gungnir | g0ldencybersec/gungnir | "CT Log Scanner" | 603 stars | Security tool | https://github.com/g0ldencybersec/gungnir |
| Freki | cristianzsh/freki | Malware analysis platform | 445 stars | Security tool | https://github.com/cristianzsh/freki |
| Draupnir | the-draupnir-project/Draupnir | "A Matrix community management platform" | 253 stars | Chat moderation | https://github.com/the-draupnir-project/Draupnir |
| Gjallarhorn | ReedCopsey/Gjallarhorn; Lvcky-gg/Gjallarhorn | State/notification framework (last push 2021-01-03); "web framework for odin" | 120 and 33 stars | Dev library | https://github.com/ReedCopsey/Gjallarhorn ; https://github.com/Lvcky-gg/Gjallarhorn |
| Hávamál | fagemx/havamal | "Judgment continuity for AI agents" | 2 stars | AI agents (tiny) | https://github.com/fagemx/havamal |
| Hliðskjálf, Valaskjálf, Mímisbrunnr, Einherjar, Ratatoskr | Largest repos: 0–3 stars (Einherjar 53, Ratatoskr 30) | No well-known project | — | No | GitHub search output, 2026-11-22 |

### Inferences
- Highest collision risk in the AI-agent / dev-tool space: Bifröst (maximhq/bifrost), Huginn (huginn/huginn), Mímir (Grafana Mimir; quonic/mimir agent written in Odin), Muninn (muninndb, MCP memory), and "Odin" alone (Odin language, Odin AI, hyperf/odin).
- hyperf/odin already uses the same concept (Odin + Huginn + Muninn) for an LLM agent framework. The concept is not unique.
- "Odin" alone is ambiguous in search because of the Odin programming language. Odin-language projects also use Muninn and Gjallarhorn. A qualified name (for example "Odin agent harness") reduces confusion.
- Avoid "Skuld": the top GitHub result is a self-described "Stealer" tool.
- Lowest risk: Hliðskjálf, Valaskjálf, Mímisbrunnr, Einherjar, Hávamál, Norns (top result is a music project).

### Gaps
- Web search reported an "Odin Labs Agent Runtime (odin-agent)" on npm. The npm registry returned "Not found" for `odin-agent` (https://registry.npmjs.org/odin-agent). No source, cannot verify.
- Trademark status of any name: No source, cannot verify.
- Only GitHub top-4 results and one web search were checked. Products outside GitHub may be missed.
- "Geri" and "Urðr" (urd) were not searched on GitHub. No GitHub data for them.

## Q3. Are the crate names taken on crates.io?

### Takeaway
"odin", "odin-cli" and "odin-core" are taken. "odin-agent" is free. Every "odin-<component>" name checked is free. Most bare component names are taken.

### Cited Findings
Method: `https://crates.io/api/v1/crates/<name>`. HTTP 404 = no crate with that name. Page for each crate: `https://crates.io/crates/<name>`.

| Crate name | Status | Holder details (version, last update, description) | Source |
|---|---|---|---|
| odin | Taken | v0.1.0, 2019-08-19, "Relentless seeker of knowledge", no repository, 3,219 downloads | https://crates.io/crates/odin |
| odin-cli | Taken | v0.13.1, 2026-07-11, Windows workstation snapshot/restore CLI | https://crates.io/crates/odin-cli |
| odin-core | Taken | v1.2.3, 2026-07-01, ODIN (Open Data Interchange Notation) parser | https://crates.io/crates/odin-core |
| odin-agent | Free | 404 | https://crates.io/api/v1/crates/odin-agent |
| huginn | Taken | v1.0.0, 2025-04-06, input validation library | https://crates.io/crates/huginn |
| muninn | Taken | v0.1.0, 2020-11-12, log importer | https://crates.io/crates/muninn |
| mimir | Taken | v0.3.5, 2018-08-25, Oracle DB bindings | https://crates.io/crates/mimir |
| sleipnir | Taken | v0.4.0, 2026-11-07, Google Fonts font operations | https://crates.io/crates/sleipnir |
| draupnir | Taken | v0.3.1, 2026-11-07, boot/provisioning library | https://crates.io/crates/draupnir |
| bifrost | Taken | v0.4.0-alpha.2, 2019-08-09, real-time media communication | https://crates.io/crates/bifrost |
| heimdall | Taken | v0.2.0, 2022-06-22, service monitor using SMTP | https://crates.io/crates/heimdall |
| heimdallr | Taken | v0.1.2, 2026-09-08, theme-change watcher | https://crates.io/crates/heimdallr |
| gjallarhorn | Taken | v0.2.0, 2026-02-14, system resource monitor | https://crates.io/crates/gjallarhorn |
| yggdrasil | Taken | v0.1.0, 2019-04-04 | https://crates.io/crates/yggdrasil |
| ratatoskr | Taken | v0.1.0, 2025-12-15, Telegram bot bridge | https://crates.io/crates/ratatoskr |
| urd | Taken | v0.1.0, 2026-04-12, game dialogue language | https://crates.io/crates/urd |
| verdandi | Taken | v0.5.0, 2026-10-12, procedural game music | https://crates.io/crates/verdandi |
| skuld | Taken | v0.7.0, 2026-11-13, "A test harness…" | https://crates.io/crates/skuld |
| valhalla | Taken | v0.7.8, 2026-11-17, Valhalla routing bindings | https://crates.io/crates/valhalla |
| valkyrie | Taken | v1.0.8-beta.1, 2022-02-11 | https://crates.io/crates/valkyrie |
| gungnir, hlidskjalf, mimisbrunnr, norns, einherjar, havamal, geri, freki, valaskjalf | Free | 404 | https://crates.io/api/v1/crates/gungnir (same pattern for each) |
| odin-huginn, odin-muninn, odin-mimir, odin-mimisbrunnr, odin-hlidskjalf, odin-sleipnir, odin-gungnir, odin-draupnir, odin-bifrost, odin-heimdall, odin-heimdallr, odin-gjallarhorn, odin-yggdrasil, odin-ratatoskr, odin-norns, odin-urd, odin-verdandi, odin-skuld, odin-valhalla, odin-einherjar, odin-valkyrie, odin-havamal, odin-geri, odin-freki, odin-valaskjalf | Free | 404 | https://crates.io/api/v1/crates/odin-huginn (same pattern for each) |

### Inferences
- An "odin-" prefix keeps every checked component name free. "odin-agent" is free for the main crate.
- Bare names that are free on crates.io and have no GitHub repo over 53 stars: hlidskjalf, valaskjalf, mimisbrunnr, einherjar, havamal.

### Gaps
- Underscore variants (for example `odin_agent`) and crates.io name-equivalence rules were not checked. No source, cannot verify.
- Whether the dormant "odin" crate (2019, no repository) can be transferred: No source, cannot verify.
- Availability can change at any time after 2026-11-22.

### Source list
- Wikipedia: https://en.wikipedia.org/wiki/Odin ; https://en.wikipedia.org/wiki/Huginn_and_Muninn ; https://en.wikipedia.org/wiki/Hlidskjalf ; https://en.wikipedia.org/wiki/Valaskj%C3%A1lf ; https://en.wikipedia.org/wiki/M%C3%ADmir ; https://en.wikipedia.org/wiki/M%C3%ADmisbrunnr ; https://en.wikipedia.org/wiki/Sleipnir ; https://en.wikipedia.org/wiki/Gungnir ; https://en.wikipedia.org/wiki/Draupnir ; https://en.wikipedia.org/wiki/Bifr%C3%B6st ; https://en.wikipedia.org/wiki/Heimdall ; https://en.wikipedia.org/wiki/Gjallarhorn ; https://en.wikipedia.org/wiki/Yggdrasil ; https://en.wikipedia.org/wiki/Ratatoskr ; https://en.wikipedia.org/wiki/Norns ; https://en.wikipedia.org/wiki/Ur%C3%B0r ; https://en.wikipedia.org/wiki/Ver%C3%B0andi ; https://en.wikipedia.org/wiki/Skuld ; https://en.wikipedia.org/wiki/Valhalla ; https://en.wikipedia.org/wiki/Einherjar ; https://en.wikipedia.org/wiki/Valkyrie ; https://en.wikipedia.org/wiki/H%C3%A1vam%C3%A1l ; https://en.wikipedia.org/wiki/Geri_and_Freki ; https://en.wikipedia.org/wiki/Odin_(firmware_flashing_software) ; https://en.wikipedia.org/wiki/Odin_(disambiguation)
- Products: https://getodin.ai/ ; https://packagist.org/packages/hyperf/odin ; https://registry.npmjs.org/odin-agent
- GitHub repositories: all repository URLs in the Q2 table (GitHub API search and repo data, 2026-11-22).
- crates.io: https://crates.io/api/v1/crates/<name> and https://crates.io/crates/<name> for every name in the Q3 table (checked 2026-11-22).
