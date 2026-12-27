sap.ui.define(["videos/ext/TagSearch"], function (TagSearch) {
    "use strict";

    // Setzt die Quelle des Players auf die Video-ID des Object-Page-Kontexts.
    // Am Ende eines Videos springt die Wiedergabeliste (Tag-Suche) zum naechsten Video.
    // Die Erweiterung gilt fuer alle Object Pages: Unterseiten (z. B. ein Tag des Videos) haben eine
    // eigene ID und duerfen den Player der Videoseite nicht veraendern.
    function attachSource(oView) {
        var oCtx = oView.getBindingContext();
        var bVideo = !!oCtx && /^\/VideoSet\([^)]*\)$/.test(oCtx.getPath());
        var sId = bVideo ? oCtx.getProperty("ID") : undefined;
        var oVideo = document.getElementById("videoPlayer");
        if (!oVideo || !sId) { return; }
        oVideo.onended = function () { TagSearch.playNext(sId); };
        var sSrc = "/proxy/Video/stream/" + sId;
        if (oVideo.getAttribute("src") !== sSrc) {
            oVideo.setAttribute("src", sSrc);
            oVideo.load();
            if (TagSearch.consumeAutoplay()) {
                oVideo.addEventListener("canplay", function once() {
                    oVideo.removeEventListener("canplay", once);
                    oVideo.play().catch(function () { /* Browser blockt Autoplay ohne Nutzeraktion */ });
                });
            }
        }
    }

    // Controller-Erweiterung der Object Page (Manifest: sap.ui.controllerExtensions).
    return {
        onAfterRendering: function () {
            var oView = this.getView();
            attachSource(oView);
            // Wechselt die Auswahl in der Liste, aendert sich der Kontext der View: Quelle nachziehen.
            if (!oView.__videoPlayerBound) {
                oView.__videoPlayerBound = true;
                oView.attachModelContextChange(function () { attachSource(oView); });
            }
        }
    };
});
