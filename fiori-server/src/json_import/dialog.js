/*
 * Dialog "Import Json Data" der App Json Imports (Modul jsonimport/ext/ImportDialog).
 *
 * Datei waehlen -> Probelauf (mode=check) -> Bestaetigung -> Import (mode=run) -> Ergebnis.
 * Beide Laeufe senden denselben, einmal gelesenen Inhalt.
 */
sap.ui.define([
    "sap/m/Button",
    "sap/m/Dialog",
    "sap/m/Label",
    "sap/m/MessageBox",
    "sap/m/MessageStrip",
    "sap/m/Text",
    "sap/m/VBox",
    "sap/ui/unified/FileUploader"
], function (Button, Dialog, Label, MessageBox, MessageStrip, Text, VBox, FileUploader) {
    "use strict";

    var MAX_MB = 20;    // wie MAX_FILE in service.rs

    function send(id, mode, content) {
        return fetch("/import/" + encodeURIComponent(id) + "?mode=" + mode, {
            method: "POST",
            headers: { "Content-Type": "application/json", Accept: "application/json" },
            body: content
        }).then(function (response) {
            return response.json().catch(function () { return {}; }).then(function (body) {
                if (response.ok && body.mode) { return body; }
                throw new Error((body.error && body.error.message) || ("HTTP " + response.status));
            });
        });
    }

    function sentences(count) {
        return count === 1 ? "1 Satz" : count + " Sätze";
    }

    function summary(report) {
        var done = report.mode === "run";
        return [
            [report.created, done ? "angelegt" : "neu"],
            [report.updated, "geändert"],
            [report.unchanged, "unverändert"],
            [report.duplicates, "doppelt in der Datei"],
            [report.failed, "fehlerhaft"]
        ].map(function (part) { return part[0] + " " + part[1]; }).join(", ");
    }

    function open(id, name) {
        var content = null;
        var running = false;
        var attempt = 0;    // Laufnummer gegen veraltete Antworten

        var uploader = new FileUploader({
            width: "100%",
            buttonText: "Datei wählen",
            placeholder: "JSON-Datei",
            fileType: ["json"],
            sameFilenameAllowed: true,
            typeMissmatch: function () { fail("Nur Dateien mit der Endung .json sind möglich."); },
            change: function (event) {
                var file = event.getParameter("files") && event.getParameter("files")[0];
                reset();
                if (file) { check(file); }
            }
        });
        var result = new VBox({ width: "100%" }).addStyleClass("sapUiSmallMarginTop");
        var importButton = new Button({ text: "Importieren", type: "Emphasized", enabled: false, press: run });
        var closeButton = new Button({ text: "Abbrechen", press: function () { dialog.close(); } });
        var dialog = new Dialog({
            title: "Import Json Data: " + name,
            contentWidth: "36rem",
            content: new VBox({
                items: [new Label({ text: "JSON-Datei", labelFor: uploader }), uploader, result]
            }).addStyleClass("sapUiSmallMargin"),
            beginButton: importButton,
            endButton: closeButton,
            // Ein laufender Import laesst sich nicht abbrechen, Escape wuerde das vortaeuschen.
            escapeHandler: function (promise) {
                if (running) { promise.reject(); } else { promise.resolve(); }
            },
            afterClose: function () {
                attempt++;
                dialog.destroy();
            }
        });

        // Texte immer per setText: Im Konstruktor waeren geschweifte Klammern aus der Datei ein Binding.
        function show(type, message, errors, failed) {
            result.destroyItems();
            result.addItem(new MessageStrip({ type: type, showIcon: true }).setText(message));
            (errors || []).forEach(function (error) {
                result.addItem(new Text().setText("Satz " + error.row + ": " + error.message)
                    .addStyleClass("sapUiTinyMarginTop"));
            });
            if (errors && failed > errors.length) {
                result.addItem(new Text().setText("… und " + sentences(failed - errors.length) + " mit weiteren Fehlern")
                    .addStyleClass("sapUiTinyMarginTop"));
            }
        }

        function reset() {
            attempt++;
            content = null;
            importButton.setEnabled(false);
            result.destroyItems();
        }

        function fail(message) {
            reset();
            show("Error", message);
        }

        function check(file) {
            if (file.size > MAX_MB * 1024 * 1024) {
                fail("Die Datei ist zu groß, erlaubt sind " + MAX_MB + " MB.");
                return;
            }
            var current = attempt;
            dialog.setBusy(true);
            file.arrayBuffer().then(function (buffer) {
                return send(id, "check", buffer).then(function (report) {
                    if (current !== attempt) { return; }
                    var writes = report.created + report.updated;
                    content = buffer;
                    importButton.setEnabled(writes > 0);
                    show(report.failed ? "Warning" : "Information",
                        "Probelauf: " + summary(report) + ". " +
                        (writes ? "Es wurde noch nichts gespeichert." : "Es gibt nichts zu importieren."),
                        report.errors, report.failed);
                });
            }).catch(function (error) {
                if (current === attempt) { fail("Probelauf fehlgeschlagen: " + error.message); }
            }).finally(function () {
                if (!dialog.isDestroyed()) { dialog.setBusy(false); }
            });
        }

        function run() {
            running = true;
            dialog.setBusy(true);
            send(id, "run", content).then(function (report) {
                show(report.failed ? "Warning" : "Success", "Import beendet: " + summary(report) + ".",
                    report.errors, report.failed);
            }).catch(function (error) {
                // Ohne Antwort ist offen, wie weit der Import kam. Ein neuer Lauf legt nichts doppelt an.
                show("Error", "Import fehlgeschlagen: " + error.message +
                    ". Ein Teil der Sätze kann schon gespeichert sein.");
            }).finally(function () {
                running = false;
                content = null;
                uploader.setEnabled(false);
                importButton.setVisible(false);
                closeButton.setText("Schließen");
                dialog.setBusy(false);
                closeButton.focus();
            });
        }

        dialog.open();
    }

    function openFor(context) {
        if (!context) { return; }
        context.requestProperty(["ID", "name", "IsActiveEntity", "HasActiveEntity"]).then(function (values) {
            if (!values[2] && !values[3]) {
                MessageBox.information("Dieser Import ist noch ein Entwurf. Bitte zuerst sichern.");
                return;
            }
            open(values[0], values[1] || "");
        }).catch(function (error) {
            MessageBox.error("Der Import konnte nicht gelesen werden: " + error.message);
        });
    }

    return {
        openFromList: function (context, selected) {
            openFor(selected && selected[0]);
        },
        openFromPage: function (context) {
            openFor(context);
        }
    };
});
