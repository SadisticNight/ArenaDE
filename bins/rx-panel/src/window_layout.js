const desktop = workspace.currentDesktop;
const windows = workspace.windowList().filter(window =>
    window.normalWindow && window.moveable && window.resizeable &&
    !window.minimized && !window.fullScreen &&
    (window.desktops.length === 0 || window.desktops.includes(desktop)) &&
    (window.activities.length === 0 || window.activities.includes(workspace.currentActivity))
);

for (const output of workspace.screens) {
    const group = windows.filter(window => window.output === output);
    const area = workspace.clientArea(KWin.MaximizeArea, output, desktop);
    group.forEach((window, index) => {
        let {x, y, width, height} = area;
        if (layoutMode === "cascade") {
            const step = group.length > 1
                ? Math.min(32, Math.floor(Math.min(width, height) / (3 * (group.length - 1))))
                : 0;
            x += step * index;
            y += step * index;
            width -= step * (group.length - 1);
            height -= step * (group.length - 1);
        } else if (layoutMode === "stack") {
            const offset = Math.floor(height * index / group.length);
            y += offset;
            height = Math.floor(height * (index + 1) / group.length) - offset;
        } else {
            const offset = Math.floor(width * index / group.length);
            x += offset;
            width = Math.floor(width * (index + 1) / group.length) - offset;
        }
        window.setMaximize(false, false);
        window.frameGeometry = {x, y, width, height};
    });
}
