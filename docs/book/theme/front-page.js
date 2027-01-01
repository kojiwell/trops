// Not named book.js, because that would replace the script of mdBook.
//
// The title leads to the front page, which is one directory above the book.
(() => {
    const title = document.querySelector(".menu-title");
    if (title) {
        const link = document.createElement("a");
        link.href = `${path_to_root}../`;
        link.title = "The front page of trops";
        link.append(...title.childNodes);
        title.append(link);
    }
    // The dark theme has the colors of trops, and not those of its name.
    const dark = document.getElementById("mdbook-theme-navy");
    if (dark) {
        dark.textContent = "Dark";
    }
})();
