(function () {
    "use strict";

    var messages = window.PORCULA_MESSAGES || {};
    var names = ["en", "ru", "uk"];
    var storageKey = "porcula_language";
    var language = "en";
    var sources = Object.create(null);
    var genreLabels = window.PORCULA_GENRE_LABELS || {};
    var observer;
    var select;

    Object.keys(messages).forEach(function (key) {
        sources[messages[key][1]] = key;
    });

    function valid(value) {
        return names.indexOf(value) !== -1 ? value : "en";
    }

    function t(key, params) {
        var entry = messages[key];
        var value = entry ? (entry[names.indexOf(language)] || entry[0]) : key;
        return value.replace(/\{(\w+)\}/g, function (match, name) {
            return params && Object.prototype.hasOwnProperty.call(params, name) ? String(params[name]) : match;
        });
    }

    function bindText(node) {
        var parent = node.parentElement;
        if (!parent || parent.closest("script, style, #content, #cloud, #letters, #list tbody, .list-result tbody, #log_content, #events_content, #index_info_details dd, #error, .find_words, #ui-tooltip")) return;
        if (parent.closest("#reader-toc") && !parent.matches("#reader-toc > button")) return;
        if (parent.tagName === "TITLE" && document.getElementById("content")) return;
        if (parent.closest("#result tbody") && !parent.matches(".gridc .n, .gridc .n2, [data-i18n-key]")) return;
        var current = node.nodeValue;
        var info = node._porculaI18n;
        var trimmed = current.trim();
        if (!info || info.last !== current) {
            var key = parent.getAttribute("data-i18n-key") || sources[trimmed];
            if (!key) return;
            info = node._porculaI18n = {
                key: key,
                before: (current.match(/^\s*/) || [""])[0],
                after: (current.match(/\s*$/) || [""])[0]
            };
        }
        var next = info.before + t(info.key) + info.after;
        info.last = next;
        if (current !== next) node.nodeValue = next;
    }

    function bindAttributes(element) {
        if (element.closest("#content, #reader-toc") && !element.matches("#reader-toc, #reader-toc > button, #content .table-scroll")) return;
        var bindings = element._porculaI18nAttrs || (element._porculaI18nAttrs = {});
        ["title", "aria-label", "data-tooltip", "placeholder", "alt", "value"].forEach(function (name) {
            if (name === "value" && !(element.tagName === "INPUT" && element.type === "button")) return;
            var current = name === "title" && !element.hasAttribute(name) ? element._tooltipTitle : element.getAttribute(name);
            if (!current) return;
            var info = bindings[name];
            if (!info || info.last !== current) {
                var key = sources[current];
                if (!key) return;
                info = bindings[name] = {key: key};
            }
            var next = t(info.key);
            info.last = next;
            if (name === "title" && !element.hasAttribute(name)) element._tooltipTitle = next;
            else if (current !== next) element.setAttribute(name, next);
        });
    }

    function scan(node) {
        if (node.nodeType === 3) {
            bindText(node);
        } else if (node.nodeType === 1) {
            bindAttributes(node);
            if (node.matches("script, style, #content, #reader-toc, #log_content, #events_content")) {
                if (node.id === "reader-toc") {
                    var close = node.querySelector("button");
                    if (close) scan(close);
                }
                return;
            }
            for (var child = node.firstChild; child; child = child.nextSibling) scan(child);
        } else if (node.nodeType === 9) {
            scan(node.documentElement);
        }
    }

    function apply() {
        document.documentElement.lang = language;
        if (select) {
            select.value = language;
            select.setAttribute("aria-label", t("language.label"));
        }
        scan(document);
        document.dispatchEvent(new Event("porcula:languagechange"));
    }

    function setLanguage(value, persist) {
        language = valid(value);
        if (persist) {
            try { window.localStorage.setItem(storageKey, language); } catch (e) { /* Session-only choice. */ }
        }
        apply();
    }

    function genre(code, fallback) {
        var entry = Object.prototype.hasOwnProperty.call(genreLabels, code) ? genreLabels[code] : null;
        if (language === "ru" || !Array.isArray(entry)) return fallback || code;
        var value = entry[language === "uk" ? 1 : 0] || entry[0];
        return typeof value === "string" && value ? value : fallback || code;
    }

    try { language = valid(window.localStorage.getItem(storageKey)); } catch (e) { /* Use English. */ }
    window.porculaI18n = {t: t, genre: genre, language: function () { return language; }, setLanguage: setLanguage, scan: scan};

    function init() {
        var panel = document.createElement("div");
        panel.className = "language-panel";
        select = document.createElement("select");
        ["English", "Русский", "Українська"].forEach(function (label, i) {
            var option = document.createElement("option");
            option.value = names[i];
            option.textContent = label;
            select.appendChild(option);
        });
        select.addEventListener("change", function () { setLanguage(select.value, true); });
        panel.appendChild(select);
        var readerControls = document.querySelector(".reader-controls");
        (readerControls || document.body).appendChild(panel);
        apply();
        if (window.MutationObserver) {
            observer = new MutationObserver(function (records) {
                records.forEach(function (record) {
                    if (record.type === "characterData") scan(record.target);
                    else if (record.type === "attributes") bindAttributes(record.target);
                    else Array.prototype.forEach.call(record.addedNodes, scan);
                });
            });
            observer.observe(document.documentElement, {
                subtree: true, childList: true, characterData: true, attributes: true,
                attributeFilter: ["title", "aria-label", "data-tooltip", "placeholder", "alt", "value"]
            });
        }
    }

    window.addEventListener("storage", function (event) {
        if (event.key === storageKey || event.key === null) {
            try { setLanguage(window.localStorage.getItem(storageKey), false); } catch (e) { /* Ignore inaccessible storage. */ }
        }
    });
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init);
    else init();
})();
