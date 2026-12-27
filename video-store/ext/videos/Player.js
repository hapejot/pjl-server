sap.ui.define(["sap/base/util/ObjectPath", "fiori/ext/FacetSearch"], function (ObjectPath, FacetSearch) {
    "use strict";

    var bAutoplay = false; // Das naechste geladene Video direkt starten

    // Am Dokument registriert, weil UI5 das Videoelement beim Neuzeichnen ersetzt. Medienereignisse
    // steigen nicht auf, daher in der Capture-Phase.
    function onPlayer(sEvent, fnHandler) {
        document.addEventListener(sEvent, function (oEvent) {
            if (oEvent.target.id === "videoPlayer") { fnHandler(oEvent.target); }
        }, true);
    }

    // Ende eines Videos: das naechste aus der Trefferliste der Tag-Suche oeffnen und starten.
    onPlayer("ended", function (oVideo) {
        bAutoplay = FacetSearch.openNext("Video", "TagSearch", oVideo.getAttribute("src").split("/").pop());
    });
    onPlayer("canplay", function (oVideo) {
        if (!bAutoplay) { return; }
        bAutoplay = false;
        oVideo.play().catch(function () { /* Browser blockt Autoplay ohne Nutzeraktion */ });
    });

    var PLAYER = {
        // Klick auf ein Thumbnail: springt zur Zeit des Thumbnails und startet die Wiedergabe.
        seek: function (oEvent) {
            var iSeconds = Number(oEvent.getSource().data("seconds"));
            var oVideo = document.getElementById("videoPlayer");
            if (!oVideo || isNaN(iSeconds)) { return; }
            oVideo.currentTime = iSeconds;
            oVideo.play();
        }
    };
    // Globaler Name fuer den String-Handler im Thumbnail-Fragment (videos.ext.Player.seek).
    ObjectPath.set("videos.ext.Player", PLAYER);
    return PLAYER;
});
