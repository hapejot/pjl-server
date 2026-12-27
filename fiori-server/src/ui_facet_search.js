/*
 * Facettensuche (`ui.facet_search` in ddic.json, Modul fiori/ext/FacetSearch).
 *
 * Tab der Liste: Suchmerkmale mit Trefferzahl zum An- und Abwaehlen (UND), darunter die Treffer.
 * Die Auswahl verengt die angebotenen Merkmale. Beide Abfragen sind OData:
 *   GET /Service/<Zuordnung>Set?$apply=filter(..)/groupby(..,aggregate(..))   Merkmale
 *   GET /Service/<Entitaet>Set?$filter=<via>/any(..)                          Treffer
 *
 * Zustand je Suche im Modell "facetsearch" unter /<Entitaet>__<Schluessel>; das Fragment traegt
 * die Kennung als customData "facetSearch". Das Modell haengt ui_facet_search_controller.js an die View.
 */
sap.ui.define([
    "sap/base/util/ObjectPath",
    "sap/base/Log",
    "sap/m/MessageToast",
    "sap/ui/core/UIComponent",
    "sap/ui/model/json/JSONModel",
    "fiori/ext/FacetSearchConfig",
    "fiori/ext/Format"
], function (ObjectPath, Log, MessageToast, UIComponent, JSONModel, CONFIG, Format) {
    "use strict";

    var TOP_FACETS = 50;
    var PAGE_SIZE = 100;
    var LIST_LIMIT = 200;    // Obergrenze fuer den Schluesselfilter der Standardliste
    var DEBOUNCE_MS = 250;

    var searches = {};
    var data = {};
    Object.keys(CONFIG).forEach(function (id) {
        searches[id] = {
            id: id,
            config: CONFIG[id],
            selected: [],     // Schluessel der gewaehlten Merkmale, in Auswahlreihenfolge
            names: {},        // Schluessel -> Name, auch fuer gerade nicht angebotene Merkmale
            query: "",
            sequence: 0,      // Laufnummer gegen veraltete Antworten
            timer: null,
            opened: []        // Trefferreihenfolge beim letzten Oeffnen
        };
        data[id] = {
            facets: [], matches: 0, results: [], hasMore: false, selectedCount: 0,
            facetError: "", resultError: ""
        };
    });
    var model = new JSONModel(data);

    function set(search, name, value) {
        model.setProperty("/" + search.id + "/" + name, value);
    }

    function getJson(url) {
        return fetch(url, { headers: { Accept: "application/json" } }).then(function (res) {
            if (res.ok) { return res.json(); }
            return res.json().catch(function () { return {}; }).then(function (body) {
                throw new Error((body.error && body.error.message) || ("HTTP " + res.status));
            });
        });
    }

    function quote(text) {
        return "'" + String(text).replace(/'/g, "''") + "'";
    }

    function literal(value, isText) {
        return isText ? quote(value) : String(value);
    }

    // Lambda-Bedingung: Dem Treffer unter `path` ist das Merkmal `value` zugeordnet.
    function assigned(c, path, value) {
        return path + "/any(l:" + (c.linkDraft ? "l/IsActiveEntity eq true and " : "") +
            "l/" + c.toId + " eq " + literal(value, c.toText) + ")";
    }

    function facetsUrl(search) {
        var c = search.config;
        var filter = (c.linkDraft ? ["IsActiveEntity eq true"] : [])
            .concat([c.toId + " ne null", c.backId + " ne null"], c.linkFilter);
        search.selected.forEach(function (value) {
            filter.push(c.toId + " ne " + literal(value, c.toText));
            filter.push(assigned(c, c.back + "/" + c.via, value));
        });
        if (search.query) {
            filter.push("contains(tolower(" + c.to + "/" + c.toTitle + ")," + quote(search.query.toLowerCase()) + ")");
        }
        var apply = "filter(" + filter.join(" and ") + ")/groupby((" + c.toId + "," + c.to + "/" + c.toTitle + ")," +
            "aggregate(" + c.backId + " with countdistinct as hits))";
        return "/Service/" + c.linkSet + "?$apply=" + encodeURIComponent(apply) +
            "&$orderby=" + encodeURIComponent("hits desc," + c.to + "/" + c.toTitle) + "&$top=" + TOP_FACETS;
    }

    function resultsUrl(search, skip, top) {
        var c = search.config;
        var filter = (c.draft ? ["IsActiveEntity eq true"] : []).concat(c.filter, search.selected.map(function (value) {
            return assigned(c, c.via, value);
        }));
        var select = [c.idField, c.title].concat(c.fields.map(function (f) { return f.name; }));
        select = select.filter(function (name, i) { return select.indexOf(name) === i; });
        return "/Service/" + c.set + "?$count=true&$select=" + select.join(",") +
            "&$orderby=" + encodeURIComponent(c.title === c.idField ? c.idField : c.title + "," + c.idField) + "&$top=" + top + "&$skip=" + skip +
            (filter.length ? "&$filter=" + encodeURIComponent(filter.join(" and ")) : "");
    }

    function refresh(search) {
        search.sequence++;
        loadFacets(search);
        loadResults(search, 0);
    }

    function loadFacets(search) {
        var c = search.config;
        var sequence = search.sequence;
        var selected = search.selected.slice();
        getJson(facetsUrl(search)).then(function (body) {
            if (sequence !== search.sequence) { return; }
            // Gewaehlte Merkmale bleiben sichtbar, damit man sie abwaehlen kann.
            var facets = selected.map(function (value) {
                return { id: value, label: search.names[value], selected: true };
            });
            body.value.forEach(function (row) {
                var name = (row[c.to] && row[c.to][c.toTitle]) || String(row[c.toId]);
                search.names[row[c.toId]] = name;
                facets.push({ id: row[c.toId], label: name + " (" + row.hits + ")", selected: false });
            });
            set(search, "facets", facets);
            set(search, "selectedCount", selected.length);
            set(search, "facetError", "");
        }).catch(function (error) {
            if (sequence !== search.sequence) { return; }
            set(search, "facetError", "Suchmerkmale konnten nicht geladen werden: " + error.message);
        });
    }

    function loadResults(search, skip) {
        var c = search.config;
        var sequence = search.sequence;
        getJson(resultsUrl(search, skip, PAGE_SIZE)).then(function (body) {
            if (sequence !== search.sequence) { return; }
            var rows = body.value.map(function (row) {
                var id = row[c.idField];
                return {
                    id: id,
                    name: row[c.title] || String(id),
                    image: c.image ? c.image.split("{ID}").join(encodeURIComponent(id)) : "",
                    info: c.fields.map(function (f) {
                        var value = row[f.name];
                        if (value === null || value === undefined) { return ""; }
                        return f.format ? Format[f.format](value) : String(value);
                    }).filter(Boolean).join(" · ")
                };
            });
            if (skip > 0) { rows = model.getProperty("/" + search.id + "/results").concat(rows); }
            var matches = Number(body["@odata.count"]);
            set(search, "results", rows);
            set(search, "matches", matches);
            set(search, "hasMore", rows.length < matches);
            set(search, "resultError", "");
        }).catch(function (error) {
            if (sequence !== search.sequence) { return; }
            set(search, "resultError", "Treffer konnten nicht geladen werden: " + error.message);
        });
    }

    // Suche, zu deren Tab das Control gehoert.
    function searchOf(control) {
        for (var c = control; c; c = c.getParent()) {
            var id = c.data && c.data("facetSearch");
            if (id) { return searches[id]; }
        }
        throw new Error("Control ausserhalb einer Facettensuche");
    }

    // Listenseite des Controls: die View, deren Controller die Filterleiste kennt.
    function pageOf(control) {
        for (var c = control; c; c = c.getParent()) {
            if (c.isA("sap.ui.core.mvc.View") && c.getController() && c.getController()._getFilterBarControl) {
                return c;
            }
        }
        return null;
    }

    function navigateTo(c, id, control) {
        var key = c.idField + "=" + literal(id, c.idText) + (c.draft ? ",IsActiveEntity=true" : "");
        var shell = sap.ui.require("sap/ushell/Container") || (sap.ushell && sap.ushell.Container);
        if (shell) {
            shell.getServiceAsync("CrossApplicationNavigation").then(function (navigation) {
                navigation.toExternal({
                    target: { semanticObject: c.entity, action: "Detail" },
                    params: { ID: id },
                    appSpecificRoute: "&/" + c.set + "(" + key + ")"
                });
            }).catch(function (error) {
                Log.error("Facettensuche: Navigation fehlgeschlagen", error);
                MessageToast.show("Navigation fehlgeschlagen");
            });
            return;
        }
        // Ohne Launchpad: Router der Listenseite.
        var router = control && pageOf(control) && UIComponent.getRouterFor(pageOf(control));
        if (router) {
            router.navTo(c.entity + "ObjectPage", { key: key });
        } else {
            MessageToast.show("Navigation nicht verfügbar");
        }
    }

    // Uebernimmt Schluessel als Bedingung in die Filterleiste der Standardliste.
    function applyToList(search, control, ids) {
        var page = pageOf(control);
        var filterBar = page && page.getController()._getFilterBarControl();
        if (!filterBar) {
            MessageToast.show("Filterleiste nicht gefunden");
            return;
        }
        var field = search.config.idField;
        var conditions = {};
        conditions[field] = ids.map(function (id) {
            return { operator: "EQ", values: [id], validated: "Validated" };
        });
        filterBar.setFilterConditions(conditions);
        var applied = (filterBar.getFilterConditions() || {})[field] || [];
        if (applied.length !== ids.length) {
            MessageToast.show("Die Filterleiste unterstützt den Schlüsselfilter nicht");
            return;
        }
        var api = filterBar.getParent();
        if (api && api.triggerSearch) { api.triggerSearch(); }
        var tabs = page.findAggregatedObjects(true, function (c) { return c.isA("sap.m.IconTabBar"); })[0];
        if (tabs && tabs.getItems().length) {
            tabs.setSelectedKey(tabs.getItems()[0].getKey());
        }
    }

    var FACET_SEARCH = {
        // Suchfeld: Eingabe verzoegert uebernehmen.
        search: function (event) {
            var search = searchOf(event.getSource());
            var text = event.getParameter("newValue");
            if (text === undefined) { text = event.getParameter("query"); }
            search.query = (text || "").trim();
            clearTimeout(search.timer);
            search.timer = setTimeout(function () { refresh(search); }, DEBOUNCE_MS);
        },
        toggle: function (event) {
            var button = event.getSource();
            var search = searchOf(button);
            var id = button.getBindingContext("facetsearch").getProperty("id");
            search.selected = search.selected.filter(function (value) { return value !== id; });
            if (button.getPressed()) { search.selected.push(id); }
            refresh(search);
        },
        clear: function (event) {
            var search = searchOf(event.getSource());
            search.selected = [];
            refresh(search);
        },
        more: function (event) {
            var search = searchOf(event.getSource());
            loadResults(search, model.getProperty("/" + search.id + "/results").length);
        },
        // Klick auf einen Treffer: Reihenfolge merken (siehe openNext), dann navigieren.
        open: function (event) {
            var control = event.getSource();
            var search = searchOf(control);
            search.opened = model.getProperty("/" + search.id + "/results").map(function (row) { return row.id; });
            navigateTo(search.config, control.getBindingContext("facetsearch").getProperty("id"), control);
        },
        // Fuer eigene Controller: oeffnet den Treffer nach `id` der zuletzt geoeffneten Trefferliste.
        // Liefert false, wenn `id` nicht aus der Suche geoeffnet wurde oder der letzte Treffer ist.
        openNext: function (entity, key, id) {
            var search = searches[entity + "__" + key];
            var at = search ? search.opened.indexOf(id) : -1;
            if (at < 0 || at + 1 >= search.opened.length) { return false; }
            navigateTo(search.config, search.opened[at + 1]);
            return true;
        },
        // Treffer (bis LIST_LIMIT) in die Standardliste uebernehmen.
        showInList: function (event) {
            var control = event.getSource();
            var search = searchOf(control);
            getJson(resultsUrl(search, 0, LIST_LIMIT)).then(function (body) {
                var ids = body.value.map(function (row) { return row[search.config.idField]; });
                var count = Number(body["@odata.count"]);
                applyToList(search, control, ids);
                if (count > ids.length) {
                    MessageToast.show("Nur die ersten " + ids.length + " von " + count + " Treffern übernommen");
                }
            }).catch(function (error) {
                MessageToast.show("Treffer konnten nicht geladen werden: " + error.message);
            });
        },
        resetList: function (event) {
            applyToList(searchOf(event.getSource()), event.getSource(), []);
        },
        // Listenseite geoeffnet: Modell anhaengen und die Suchen ihrer Entitaet laden.
        attach: function (view) {
            var viewData = view.getViewData() || {};
            var path = viewData.contextPath || ("/" + viewData.entitySet);
            var own = Object.keys(searches).filter(function (id) { return "/" + searches[id].config.set === path; });
            if (!own.length) { return; }
            view.setModel(model, "facetsearch");
            own.forEach(function (id) { refresh(searches[id]); });
        }
    };
    // Globaler Name fuer die String-Handler im Fragment.
    ObjectPath.set("fiori.ext.FacetSearch", FACET_SEARCH);
    return FACET_SEARCH;
});
