// Controller-Erweiterung der Listenseite: haengt die Facettensuchen an die View.
sap.ui.define(["fiori/ext/FacetSearch"], function (FacetSearch) {
    "use strict";
    return {
        onInit: function () {
            FacetSearch.attach(this.getView());
        }
    };
});
