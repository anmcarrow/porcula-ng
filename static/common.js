function esc(unsafe) {
    if (!(typeof (unsafe) === "string")) return unsafe;
    return unsafe.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#039;");
}

function is_ebook() {
    return !!window.navigator.userAgent.match(/QtEmbedded|QtWebEngine|PocketBook/);
}

if (!Math.trunc) { //polyfill for old eBooks
    Math.trunc = function (v) {
        v = +v;
        if (!isFinite(v)) return v;
        return (v - v % 1) || (v < 0 ? -0 : v === 0 ? v : 0);
    };
}

//certain olde browser have no localStorage and does not allow polyfill it
var storage = window.localStorage ? window.localStorage : {
    _data       : {},
    setItem     : function(id, val) { return this._data[id] = String(val); },
    getItem     : function(id) { return this._data.hasOwnProperty(id) ? this._data[id] : undefined; },
    removeItem  : function(id) { return delete this._data[id]; },
    clear       : function() { return this._data = {}; }
};

function size_pretty(s) {
    if (s < 1024) { return s + ""; }
    s = Math.trunc(s / 1024);
    if (s < 1024) { return s + "K"; }
    s = Math.trunc(s / 1024);
    if (s < 1024) { return s + "M"; }
    s = Math.trunc(s / 1024);
    return s + "G";
}

function sort_by_prop(obj,prop) {
    var keys = Object.keys(obj);
    return keys.sort(function(a,b) {
        var a = obj[a][prop];
        var b = obj[b][prop];
        if (a=="" || a==undefined) return +1; //to end
        if (b=="") return -1; //to end
        return a.localeCompare(b);
    });
}

if (window.jQuery) {
    jQuery(document).ajaxStart(function () { jQuery("#loading").show(); });
    jQuery(document).ajaxStop(function () { jQuery("#loading").hide(); });
}

(function () {
    var selector = 'button, a[href], input:not([type="hidden"]), select, textarea, label, [data-tooltip]';
    var timer, target, tooltip;

    function hide() {
        clearTimeout(timer);
        if (tooltip) tooltip.hidden = true;
        if (target && tooltip) {
            var ids = (target.getAttribute("aria-describedby") || "").split(/\s+/).filter(function (id) {
                return id && id !== tooltip.id;
            });
            if (ids.length) target.setAttribute("aria-describedby", ids.join(" "));
            else target.removeAttribute("aria-describedby");
        }
        target = null;
    }

    function textFor(element) {
        var title = element.getAttribute("title");
        if (title) {
            element._tooltipTitle = title;
            element.removeAttribute("title");
        }
        var control = element.tagName === "LABEL" ? element.control : null;
        var label = element.labels && element.labels.length ? element.labels[0].textContent : "";
        var text = element.getAttribute("data-tooltip") || title || element._tooltipTitle ||
            (control && (control.getAttribute("data-tooltip") || control.getAttribute("aria-label"))) ||
            element.getAttribute("aria-label") || label || element.value || element.textContent;
        text = (text || "").trim();
        if (!text && element.querySelector("img[alt]")) text = element.querySelector("img[alt]").alt;
        return text;
    }

    function schedule(element) {
        hide();
        var text = textFor(element);
        if (!text) return;
        target = element;
        timer = setTimeout(function () {
            if (!element.isConnected) { hide(); return; }
            if (!tooltip) {
                tooltip = document.createElement("div");
                tooltip.id = "ui-tooltip";
                tooltip.setAttribute("role", "tooltip");
                document.body.appendChild(tooltip);
            }
            tooltip.textContent = text;
            tooltip.hidden = false;
            var ids = element.getAttribute("aria-describedby");
            element.setAttribute("aria-describedby", ids ? ids + " " + tooltip.id : tooltip.id);
            var rect = element.getBoundingClientRect();
            var tip = tooltip.getBoundingClientRect();
            var top = rect.bottom + 8;
            if (top + tip.height > window.innerHeight) top = Math.max(8, rect.top - tip.height - 8);
            tooltip.style.top = top + "px";
            tooltip.style.left = Math.max(8, Math.min(rect.left, window.innerWidth - tip.width - 8)) + "px";
        }, 1000);
    }

    document.addEventListener("mouseover", function (event) {
        var element = event.target.closest(selector);
        if (element && (!event.relatedTarget || !element.contains(event.relatedTarget))) schedule(element);
    });
    document.addEventListener("mouseout", function (event) {
        if (target && target.contains(event.target) && (!event.relatedTarget || !target.contains(event.relatedTarget))) hide();
    });
    document.addEventListener("focusin", function (event) {
        var element = event.target.closest(selector);
        if (element) schedule(element);
    });
    document.addEventListener("focusout", hide);
    document.addEventListener("click", hide);
    document.addEventListener("scroll", hide, true);
    document.addEventListener("keydown", function (event) { if (event.key === "Escape") hide(); });
    window.addEventListener("resize", hide);
})();
