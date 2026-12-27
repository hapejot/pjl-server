# Projekt-Review `pjl-server`

Stand: 27.11.2026, Commit `b33e029` („Smalltalk scripting hook“) plus
uncommittete Änderungen in `fiori-server/src/smalltalk.rs`,
`smalltalk-hooks/Cargo.toml` und `smalltalk-hooks/src/lib.rs`.

**Aktualisierung (27.11.2026, 2. Durchgang):** Die drei als kritisch/hoch
eingestuften Code-Befunde 1–3 sind behoben (siehe [Abschnitt 7](#7-behobene-befunde)).
Befund 4 (Usermanagement) und Befund 5 (Ressourcenbegrenzung der Hooks)
bleiben auf Wunsch bewusst unverändert.

## 1. Zusammenfassung

`pjl-server` ist ein Cargo-Workspace mit 17 Member-Crates (≈ 43.000 Zeilen
Rust) plus einem separaten Demo-Crate. Kern ist ein metadatengetriebener
OData-V4-/Fiori-Elements-Server: Ein Data Dictionary (DDIC, `ddic.json`)
beschreibt Entitäten, Beziehungen und Apps; daraus erzeugt der Server
`$metadata`, Fiori-Launchpad-Kacheln, Draft-Handling und CRUD auf
austauschbaren Storage-Backends (SQLite, PostgreSQL, YAML). Fachlogik lässt
sich per Rhai- oder Smalltalk-Hooks einhängen.

Die Architektur ist durchdacht und sauber geschichtet (Vertrag
`data-store` → Backends, `relational-core` als treiberunabhängiger
SQL-Generator, gemeinsame Conformance-Suites). Die Testbasis ist für ein
Projekt dieser Größe gut (568 Tests).

**Wichtigste Befunde:**

| # | Priorität | Befund | Status |
|---|-----------|--------|--------|
| 1 | **Kritisch** | Arbeitsstand kompilierte nicht (`fiori-server/src/smalltalk.rs:306`). | ✅ behoben |
| 2 | **Hoch** | `smalltalk-hooks`-Test `poc_crm_account_rules_load_and_validate_draft` schlug fehl → CI rot. | ✅ behoben |
| 3 | **Hoch** | Request-Panics durch `unwrap()` bei verschachtelten `$expand`-Optionen (`fiori-server/src/srv/mod.rs`). | ✅ behoben |
| 4 | Hoch | Authentifizierung standardmäßig aus; Identität kommt ungeprüft aus Proxy-Header. | bewusst beibehalten |
| 5 | Mittel | Skript-Hooks (v. a. Smalltalk) ohne erkennbare Zeit-/Speicherlimits. | zurückgestellt |
| 6 | Niedrig | Smalltalk-Aktionen ohne End-to-End-Test (Rhai-Aktionen sind abgedeckt). | ✅ behoben |
| 6a | **Hoch** | Aktionen konnten Felder mit Festwertliste (z. B. Status) nicht setzen. | ✅ behoben |
| 6b | **Hoch** | Projekte mit Rhai- **und** Smalltalk-Skripten starteten nicht, sobald Aktionen definiert waren. | ✅ behoben |
| 7 | Mittel | OData-Filterparser akzeptiert unvollständige Ausdrücke (`name eq`). | offen |
| 8 | Mittel | Repository-Hygiene: temporäre Dateien, Binär-/Daten-Artefakte im Root, `Cargo.lock` ignoriert. | offen |
| 9 | Mittel | Sehr große Module (`ddic_store.rs` ≈ 3.000 Zeilen, `srv/mod.rs` ≈ 2.100 Zeilen). | offen |

## 2. Build-, Lint- und Testzustand

> **Aktueller Stand nach Fixes:** `cargo build` erfolgreich,
> `cargo test --workspace --no-fail-fast`: **563 bestanden, 0 fehlgeschlagen,
> 1 ignoriert**. Die folgenden Unterabschnitte dokumentieren den
> Ausgangszustand des ersten Durchgangs.

### Build (Arbeitsstand, 1. Durchgang)

`cargo build` / `cargo clippy --workspace --all-targets` brach ab:

```
error[E0425]: cannot find value `immutable` in this scope
   --> fiori-server/src/smalltalk.rs:306:37
302 |   Some(spec::FieldSpec::Atom {
303 |       computed,
304 |       // immutable,
305 |       ..
306 |   }) => !computed && !immutable,
```

Das Feld wurde im Pattern auskommentiert, wird aber weiter verwendet. Entweder
`immutable` wieder binden oder den Ausdruck anpassen.

### Tests (HEAD, separat ausgecheckt)

`cargo test --workspace --no-fail-fast`: **561 bestanden, 1 fehlgeschlagen,
1 ignoriert.**

```
tests::poc_crm_account_rules_load_and_validate_draft
panicked at smalltalk-hooks/src/lib.rs:737:14:
called `Result::unwrap_err()` on an `Ok` value: ()
```

Die erwartete Validierungsverletzung der CRM-Regeln (`poc-crm/scripts/AccountSet.st`)
wird nicht ausgelöst. Da `cargo test` ohne `--no-fail-fast` beim ersten roten
Crate abbricht, laufen in der CI (`.github/workflows/rust.yml`) die
nachfolgenden Crates (`spec`, `sqlite-*`, `video-store` …) gar nicht.
Vermutlich adressieren die uncommitteten Änderungen in `smalltalk-hooks`
genau das – sie sollten zusammen mit dem Build-Fix committet werden.

~~PostgreSQL-Tests werden in der CI nie ausgeführt.~~ – erledigt: Der Workflow
startet Postgres als Dienst und aktiviert das Feature `docker-tests`.

### Clippy

Nach dem Build-Fix wird auch `fiori-server` analysiert: insgesamt ca. 120
Warnungen, davon 79 in `fiori-server` (63 automatisch behebbar), 12 in
`spec`, 5 in `video-store`, 5 in `sqlite-relational-store`, 4 in
`data-store`. Überwiegend stilistisch (`collapsible_if`, redundante
Closures, unnötige Referenzen); mit `cargo clippy --fix` größtenteils
automatisch behebbar.

### CI

- Kein `cargo clippy`, kein `cargo fmt --check` in der Pipeline.
- Kein Postgres-Service-Container → Postgres-Backend ungetestet.
- Empfehlung: `cargo test --workspace --no-fail-fast`, Clippy mit
  `-D warnings` nach Bereinigung, Postgres als `services:`-Container.

## 3. Architektur

```
                ┌──────────────── fiori-server (axum) ────────────────┐
 HTTP ─────────►│ OData-Routen, $batch, FLP, Designer, Auth, Assets   │
                └──┬────────┬──────────┬─────────────┬────────────────┘
                   │        │          │             │
                 odata    spec ──► spec-schema   script-hooks (Rhai)
               (Parser) (DDIC-Modell)            smalltalk-hooks
                   │
             data-store (Trait DataStore, Drafts, Keys, Conformance-Suite)
        ┌──────────┼───────────────┬────────────────────────┐
 sqlite-data-store  odata-yaml-store  relational-core (SQL/DDL/Migration)
   (JSON-Dokumente)  (YAML-Dateien)     ├── sqlite-relational-store
                                        └── postgres-relational-store
 file-repo (Dir/ZIP/Scoped) ◄── fiori-server, pjl-pack
 Werkzeuge: json-to-ddic, odata-export/-import, pjl-pack, video-store (App)
```

**Stärken**

- Klare Trennung Vertrag/Implementierung; `relational-core` kapselt Dialekte
  sauber, Treiber-Crates enthalten nur Katalog, Parameter und Ausführung.
- Gemeinsame Conformance-Suites (`data-store/src/conformance.rs`) für alle
  Backends – sehr gut für Austauschbarkeit.
- Bezeichner werden in SQL über `quote` escaped, Werte gebunden
  (`relational-core/src/ddl.rs:35–37`, `sqlite-relational-store/src/store.rs:364–377`).
- `file-repo` normalisiert Pfade und blockt `..`/absolute Pfade
  (`file-repo/src/lib.rs:80–98`); ZIP-Auslieferung aus dem Speicher.
- Konfiguration über Umgebungsvariablen, schlankes 2-Stage-Dockerfile mit
  Non-Root-User und BuildKit-Caches.

**Schwächen**

- Die beiden Dokument-Stores (`sqlite-data-store`, `odata-yaml-store`)
  duplizieren CRUD-/Draft-/Navigationslogik
  (`sqlite-data-store/src/sqlite.rs:383–552`, `odata-yaml-store/src/yaml_store.rs:288–470`).
- Auch die relationalen Stores sind zu großen Teilen parallel aufgebaut
  (`sqlite-relational-store/src/store.rs:320–377` ↔ `postgres-relational-store/src/store.rs:319–379`);
  gemeinsame Abläufe könnten nach `relational-core` wandern.
- Kein Top-Level-`README.md`; Einstieg nur über `docs/` und Kommentare in
  `compose.yaml`/`Dockerfile`.

## 4. Befunde je Crate

### `fiori-server` (≈ 18.100 Zeilen)

- ~~**Panic im Request-Pfad**: `parse_nested_query` rief
  `Expr::parse(..).unwrap()` sowie `.parse().unwrap()` für `$top`/`$skip`
  auf; `…?$expand=Nav($top=abc)` ließ den Handler paniken.~~ **Behoben**, siehe
  Abschnitt 7.
- ~~**Aktionen und Felder mit Festwertliste**~~ – **behoben** (Abschnitt 7).
  Ein Feld mit Werteliste (z. B. `status` in poc-crm und Workbench) wird beim
  Aktivieren zu einem Lookup mit Spalte `status_ID`
  (`spec/src/data_dictionary.rs`, `apply_value_list_lookups`). Die
  Patch-Prüfung der Aktionen akzeptierte nur Atome und lehnte solche Felder
  mit „Feld 'status' kann durch eine Aktion nicht geaendert werden“ ab,
  obwohl die Oberfläche sie über die Wertehilfe bearbeiten kann. Die Prüfung
  war außerdem in `src/script.rs` und `src/smalltalk.rs` dupliziert.
- ~~**Gemischte Skriptsprachen**~~ – **behoben** (Abschnitt 7). Rhai- und
  Smalltalk-Erweiterung verlangten jeweils *alle* DDIC-Aktionen in der eigenen
  Sprache. Ein Projekt mit `TaskSet.st` und `CustomerSet.rhai` (Workbench)
  startete deshalb nicht („TaskSet: Funktion action_start fehlt“).
- **Leere Aktions-Patches**: Eine Aktion muss einen nichtleeren Patch liefern
  (`smalltalk-hooks/src/lib.rs`, `action`). Platzhalter wie
  `action_finalize: ctx [ ^ctx ]` scheitern daher zur Laufzeit mit
  „ctx.patch muss ein nichtleeres Objekt sein“. Das ist gewollt, sollte aber
  beim Laden oder im Designer früher auffallen.
- **Lesen vs. Schreiben von Festwerten**: Das Skript schreibt den Code, liest
  in `ctx record` aber weiterhin nur `status_ID` (UUID). Für Prüfungen wie
  „nur starten, wenn offen“ wäre der Code im gelesenen Satz hilfreich.
- **Auth** *(bewusst beibehalten)* (`src/auth.rs`, `src/config.rs:80–84,190`): `AUTH_REQUIRED`
  standardmäßig `false`, ohne Header gilt `none@localhost`. Die Identität
  wird ungeprüft aus `X-Forwarded-User` übernommen – nur sicher, wenn der
  Server ausschließlich hinter einem Proxy erreichbar ist, der den Header
  überschreibt. Empfehlung: Default für Produktion umkehren, optional
  Trusted-Proxy-Prüfung (Quell-IP/Shared Secret), Tests mit
  `auth_required=true`.
- **Modulgröße**: `src/ddic_store.rs` (2.975), `src/srv/mod.rs` (2.135),
  `src/flp.rs` (864), `src/server.rs` (669), `src/hook.rs` (659). Aufteilen
  nach Verantwortung (Query-Parsing, Handler, Metadaten, Draft-Logik).
- ≈ 158 `unwrap`/`expect` außerhalb von Tests – die meisten unkritisch, aber
  Request-Pfade sollten systematisch geprüft werden.
- Kein CORS-Layer – unkritisch bei Same-Origin-Betrieb, sollte aber bewusst
  dokumentiert sein.
- Positiv: breite Integrationstests (`tests/draft_modes.rs`, `tests/value_help.rs`,
  `tests/hook_conformance.rs`, `src/batch/tests.rs`).

### Storage: `data-store`, `sqlite-data-store`, `odata-yaml-store`, `relational-core`, `sqlite-/postgres-relational-store`, `file-repo`

- **Pfadkonstruktion im YAML-Store** (`odata-yaml-store/src/yaml_store.rs:39–50`):
  `set_name` und Text-Schlüssel (`KeyValue::parse` akzeptiert jeden
  Nicht-UUID-String, `data-store/src/key.rs:19–23`, `storage_id` in `:82`)
  werden ungeprüft zu Dateipfaden. Ein Schlüssel wie `'../../x'` würde aus
  dem Store-Verzeichnis ausbrechen. Das Risiko ist derzeit begrenzt, weil der
  YAML-Store nur in `fiori-server/src/bin/bootstrap.rs`, Beispielen und Tests
  verwendet wird – sollte aber vor produktiver Nutzung validiert werden.
- **Panics statt Fehler**: `expect` bei Lock-Poisoning und bei
  `create_dir_all` (`odata-yaml-store/src/yaml_store.rs:32–43`,
  `sqlite-data-store/src/sqlite.rs:69–82`).
- **Verschluckte Fehler**: `count` u. ä. liefern bei Fehlern `0`/leer
  (`odata-yaml-store/src/yaml_store.rs:293–298`, `sqlite-data-store/src/sqlite.rs:177–192,406–410`).
- **Nicht-atomare Draft-Aktivierung** über mehrere Datensätze ohne
  Transaktion (`odata-yaml-store/src/yaml_store.rs:454–466`,
  `sqlite-data-store/src/sqlite.rs:536–549`).
- `relational-core/src/sql.rs:368–381` (`filter_raw`) nimmt beliebiges SQL
  an – nur für vertrauenswürdige, interne Fragmente verwenden und so
  dokumentieren/kapseln (`pub(crate)`).
- `file-repo`: `DirRepository` folgt Symlinks unterhalb der Wurzel
  (`file-repo/src/lib.rs:113–124`); falls Sicherheitsgrenze gewünscht,
  kanonisieren und prüfen.
- Möglicherweise toter Code: `current_change`/`get_change` in beiden
  Dokument-Stores.

### Hooks: `script-hooks` (Rhai), `smalltalk-hooks`

- Rhai: Operationslimits vorhanden und getestet (`script-hooks/src/tests.rs:307–309`);
  viele `RwLock`-`unwrap`s (`src/lib.rs:163–185,494–496`).
- Smalltalk *(Limits bewusst zurückgestellt)*: keine erkennbaren Zeit-/Speicherlimits um `Interpreter::eval`
  (`smalltalk-hooks/src/lib.rs:318–339`) – eine Endlosschleife in einem
  Hook blockiert einen Worker dauerhaft.
- Ressourcen werden in ein vorhersagbares Verzeichnis
  `$TMPDIR/pjl-server-smalltalk-<pid>` extrahiert (`smalltalk-hooks/src/lib.rs:107–118`),
  ein vorhandenes Verzeichnis wird weiterverwendet. Die Verzeichnisse werden zudem nie
  entfernt: Jeder Serverstart und jeder Testlauf hinterlässt ein weiteres
  (lokal bereits > 40 Stück). Auf Mehrbenutzersystemen
  ist das ein Symlink-/Vorbelegungsrisiko; besser `tempfile::TempDir` oder
  direkt aus dem eingebetteten Speicher booten.
- Die große eingebettete `BRIDGE_SOURCE` (`lib.rs:14–103`) gehört eher in
  eine eigene Ressourcendatei.
- Fehlender Test gegen „feindliche“ bzw. lang laufende Skripte.

### Modell & Parser: `spec`, `spec-schema`, `odata`

- `spec`: Builder-Zugriffe panicken bei falscher Verwendung
  (`spec/src/relationship.rs:308–324`, `spec/src/app.rs:129–139`
  `main_entity`). Invarianten im Typ ausdrücken oder `Option`/`Result`.
  Größte Clippy-Baustelle (12 Warnungen). Große Dateien
  `data_dictionary.rs` / `entity_spec.rs` (je ≈ 1.300 Zeilen).
- `spec-schema`: solide, gut getestet; Lock-Poisoning → Panic (`src/lib.rs:304–317`).
- `odata`: **Filterparser zu nachsichtig** – `Expr::parse("name eq")` und
  `Expr::parse("name eq 1 and")` liefern `Ok`; ein unvollständiger binärer
  Ausdruck am Ende wird stillschweigend verworfen, statt einen Fehler zu
  melden. Clients bekommen so ein anderes Ergebnis als beabsichtigt statt
  eines 400. Test-Fälle für unvollständige Ausdrücke ergänzen.
- `odata`: Parser mit `Result`-Fehlern und gezielten Tests; einzelne
  `unwrap`s auf Regex-/Parserannahmen (`src/path.rs:108–120,196`,
  `src/query.rs:219,243,545`) sollten auf Erreichbarkeit mit Fremdeingaben
  geprüft werden.

### Werkzeuge: `json-to-ddic`, `odata-export`, `pjl-pack`

- `json-to-ddic`: gut getestet inkl. CLI und fehlerhafter Eingaben.
- `odata-export`: eigenes HTTP-/Chunked-Parsing (`src/http.rs:86,115`) statt
  etablierter Bibliothek (`reqwest`/`ureq`) – Wartungs- und
  Robustheitsrisiko; nur ein Test.
- `pjl-pack`: überspringt Symlinks, verifiziert das Archiv über `file-repo`.
  Größenarithmetik ungeprüft (`src/main.rs:52–53,72–77`, `checked_mul`
  verwenden); nur ein Test.

### Anwendungen: `video-store`, `hexagon_contacts_rs`

- `video-store`: eigene Routen für Streaming, Thumbnails, Tag-Suche. Der
  Stream-Pfad wird aus Mount + relativem Pfad gebildet (`src/player.rs:190`);
  es gibt Pfad-Join-Tests (`src/player/path_tests.rs`), Routen- und
  Fehlerfalltests fehlen. Das Verzeichnis ist lokal 324 MB groß
  (überwiegend ungetrackte Daten) – sicherstellen, dass `.gitignore` greift.
- `hexagon_contacts_rs`: eigenständige Demo (eigenes `Cargo.lock`, kein
  Workspace-Member, keine Verwendung durch andere Crates). Sollte entweder
  in ein eigenes Repository/`examples/` verschoben oder explizit als Demo
  gekennzeichnet werden; Regex wird bei jeder Validierung neu kompiliert
  (`src/domain/service.rs:22–23`).

## 5. Repository-Hygiene

| Thema | Befund | Empfehlung |
|-------|--------|------------|
| Getrackte Scratch-Dateien | `tmp.txt`, `run3270`, `req.http`, `ascii-latex-md.py`, `ddic-report.jq`, `srv-3270-feature-requests.md` im Root | Nach `scripts/`, `docs/` verschieben oder löschen |
| Ungetrackte Artefakte im Root | `crm.zip`, `video-store.zip`, `dump.sql`, `tmp.*`, `log`, `active-ddic.json`, `ddic.json` | Ins `tmp/` bzw. außerhalb des Repos |
| Große lokale Verzeichnisse | `tmp/` 1,8 GB, `sapui5-1.153.0/` 1,7 GB, `node_modules/` 31 MB | Ignoriert (ok); SAPUI5 ggf. per Skript laden statt manuell ablegen |
| `Cargo.lock` | in `.gitignore` | Für einen Workspace mit Binaries (`pjl-runtime`, `video-runtime`, CLI-Tools) **committen** – reproduzierbare Builds und Docker-Images |
| `.gitignore` | Einträge doppelt/überlappend (`rel-data` und `rel-data/data.sqlite`, `data.sqlite`) | Konsolidieren |
| `Dockerfile.V1` | ignoriert, aber im Root vorhanden | Entfernen, falls obsolet |
| Gemischte Sprachen | `package.json`/`tsconfig.json` im Root nur für das DDIC-Diagramm | Ggf. in `fiori-server/frontend/` verlagern |
| README | fehlt im Root | Kurzes README mit Zweck, Crate-Übersicht, Quickstart (`docker compose up`) |
| Lizenz/CLA | `LICENSE`, `NOTICE`, `CONTRIBUTING.md`, `.github/CLA.md` vorhanden | Hinweis in CONTRIBUTING: CLA-Assistant noch einzurichten |

## 6. Priorisierte Maßnahmen

1. ~~**Build reparieren**~~ – erledigt (Abschnitt 7). Die Änderungen sind noch
   zu committen.
2. **CI härten**: `--no-fail-fast`, `cargo clippy`, `cargo fmt --check`,
   ~~Postgres-Service für `PJL_TEST_POSTGRES`~~ (erledigt).
3. ~~**Request-Panics in `parse_nested_query`**~~ – erledigt; weitere
   `unwrap`s in Handlern auditieren.
4. ~~**End-to-End-Test für Smalltalk-Aktionen**~~, ~~Festwertlisten in
   Aktionen~~, ~~gemischte Skriptsprachen~~ – erledigt (Abschnitt 7).
   Offen: Festwert-Code auch im gelesenen `ctx record` anbieten; leere
   Aktions-Patches früher erkennen.
5. **Filterparser strenger machen**: unvollständige Ausdrücke ablehnen.
6. **Storage-Robustheit**: Schlüssel-/Set-Namen im YAML-Store validieren,
   Fehler nicht als `0` verschlucken, Draft-Aktivierung atomar machen.
7. **Hygiene**: Root aufräumen, `Cargo.lock` committen, README ergänzen.
8. **Refactoring** (mittelfristig): `ddic_store.rs`/`srv/mod.rs` aufteilen,
   Duplikate zwischen Dokument- bzw. relationalen Stores konsolidieren,
   Clippy-Warnungen mit `cargo clippy --fix` bereinigen.

Bewusst zurückgestellt: Auth-Defaults/Usermanagement (Befund 4) und
Zeit-/Speicherlimits für Skript-Hooks (Befund 5).

## 7. Behobene Befunde

| Befund | Änderung |
|--------|----------|
| 1 – Build-Fehler | `fiori-server/src/smalltalk.rs`: Feld `immutable` im Pattern wieder gebunden. Das Verhalten entspricht damit dem Rhai-Pfad (`fiori-server/src/script.rs`), der Oberfläche (`Core.Immutable`) und der Store-Prüfung. |
| 2 – roter Smalltalk-Test | `smalltalk-hooks/src/lib.rs`: Test an die tatsächliche Regel in `poc-crm/scripts/AccountSet.st` angepasst. Die Stadtprüfung greift nur bei `beforeDraftActivate`; der Test prüft jetzt, dass `draft_prepare` frei bleibt, `draft_activate` mit „Berlin“ scheitert und mit „Hannover“ gelingt. |
| 3 – Request-Panic | `fiori-server/src/srv/mod.rs`: neue Hilfsfunktionen `parse_filter_option` und `parse_u32_option`, genutzt von `build_query` **und** `parse_nested_query`. Ungültige `$filter`/`$top`/`$skip` innerhalb von `$expand(...)` liefern jetzt `400 Bad Request` statt eines Panics. Regressionstest `invalid_nested_expand_options_are_bad_requests` in `fiori-server/src/srv/tests.rs`. |
| 6 – fehlender Smalltalk-Aktionstest | Neu: `fiori-server/tests/smalltalk_actions.rs`. Prüft über den OData-Router: Aktion erscheint in `$metadata`, `action_start` setzt `status` und der Wert steht danach im Store, Skriptfehler (`self error:`) liefert 400 mit Meldung, Patch auf den Schlüssel `ID` wird abgelehnt, fehlende `action_…`-Methode wird beim Laden erkannt. |
| 6a – Festwertlisten in Aktionen | Neue gemeinsame Funktion `resolve_action_patch` in `fiori-server/src/extension.rs`, genutzt von Rhai- und Smalltalk-Aktionen (ersetzt die doppelte Feldprüfung). Für ein Feld mit Festwertliste nimmt sie den Code an und schreibt `{feld}_ID` mit der ID des Eintrags (`server::value_entry_key`, vorher privat `entry_key`). Unbekannte Codes → 400 mit Liste der erlaubten Codes. Test `smalltalk_action_sets_value_list_field_by_code`. |
| 6b – gemischte Skriptsprachen | `ScriptHooks::has_script` / `SmalltalkHooks::has_script`; jede Erweiterung bindet nur Aktionen von Sets mit eigenem Skript. Neue Prüfung `extension::ensure_actions_bound` in `server.rs`: jede DDIC-Aktion muss gebunden sein (ersetzt die Sonderprüfung „DDIC-Aktionen erfordern ein Skriptverzeichnis“). Test `rhai_and_smalltalk_actions_coexist`. Doku in `docs/customizing-de.md` ergänzt. |

Am Workbench-Projekt verifiziert: Der Server startet, `TaskSet.start` setzt
mit dem Code `in_progress` den Status „In Arbeit“. Das unveränderte Skript
schreibt `'active'`, das ist kein Code der Liste `TaskStatus` (sondern von
`ProjectStatus`) und wird jetzt mit verständlicher Meldung abgelehnt.

Verifikation: `cargo test --workspace --no-fail-fast` → 567 bestanden,
0 fehlgeschlagen, 1 ignoriert; `cargo clippy --workspace --all-targets`
ohne Fehler.
