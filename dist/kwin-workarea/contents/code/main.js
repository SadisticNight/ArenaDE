(function () {
    "use strict";

    const EXCLUDED_CLASSES = {
        "rx-panel": true,
        "rx-bg": true,
        "rx-notify": true,
        "rx-lock": true,
        "arenade": true
    };

    const clamping = new Set();

    function windowClass(w) {
        return w && w.resourceClass ? String(w.resourceClass) : "";
    }

    function isPanelWindow(w) {
        if (!w) {
            return false;
        }
        return windowClass(w) === "rx-panel" || Boolean(w.dock) || w.layer === 3;
    }

    function isManagedWindow(w) {
        if (!w || w.deleted || w.fullScreen) {
            return false;
        }
        if (
            w.desktopWindow ||
            w.dock ||
            w.specialWindow ||
            w.popupWindow ||
            w.splash ||
            w.utility ||
            !w.normalWindow ||
            w.layer !== 2
        ) {
            return false;
        }
        if (EXCLUDED_CLASSES[windowClass(w)]) {
            return false;
        }
        return true;
    }

    function clampWindow(w) {
        if (!isManagedWindow(w) || w.move || w.resize) {
            return;
        }
        const key = w.internalId !== undefined ? String(w.internalId) : w;
        if (clamping.has(key)) {
            return;
        }

        const area = workspace.clientArea(KWin.MaximizeArea, w);
        const full = workspace.clientArea(KWin.FullArea, w);
        if (!area || !full || area.width <= 0 || area.height <= 0) {
            return;
        }

        const hasBottom = (area.y + area.height) < (full.y + full.height) - 1;
        const hasTop = area.y > full.y + 1;
        const hasLeft = area.x > full.x + 1;
        const hasRight = (area.x + area.width) < (full.x + full.width) - 1;
        if (!hasBottom && !hasTop && !hasLeft && !hasRight) {
            return;
        }

        const g = w.frameGeometry;
        if (!g) {
            return;
        }

        let nx = g.x;
        let ny = g.y;
        let nw = g.width;
        let nh = g.height;

        const canResize = Boolean(w.resizeable);
        const canMove = Boolean(w.moveable);
        const minW = Math.min(area.width, Math.max(100, w.minSize ? w.minSize.width : 100));
        const minH = Math.min(area.height, Math.max(80, w.minSize ? w.minSize.height : 80));

        const maxMode = Number(w.maximizeMode || 0);
        if (maxMode !== 0) {
            if ((maxMode & 1) !== 0 || hasTop || hasBottom) {
                if (ny < area.y) {
                    ny = area.y;
                }
                if (canResize && nh > area.height) {
                    nh = area.height;
                }
                if (ny + nh > area.y + area.height) {
                    if (canResize) {
                        nh = Math.max(minH, area.y + area.height - ny);
                    }
                    if (ny + nh > area.y + area.height && canMove) {
                        ny = Math.max(area.y, area.y + area.height - nh);
                    }
                }
            }
            if ((maxMode & 2) !== 0 || hasLeft || hasRight) {
                if (nx < area.x) {
                    nx = area.x;
                }
                if (canResize && nw > area.width) {
                    nw = area.width;
                }
                if (nx + nw > area.x + area.width) {
                    if (canResize) {
                        nw = Math.max(minW, area.x + area.width - nx);
                    }
                    if (nx + nw > area.x + area.width && canMove) {
                        nx = Math.max(area.x, area.x + area.width - nw);
                    }
                }
            }
        } else {
            if (hasBottom) {
                const maxBottom = area.y + area.height;
                if (canResize && nh > area.height) {
                    nh = area.height;
                }
                if (ny + nh > maxBottom) {
                    if (ny <= area.y + 4 && canResize) {
                        nh = Math.max(minH, maxBottom - ny);
                    } else {
                        if (canMove) {
                            ny = Math.max(area.y, maxBottom - nh);
                        }
                        if (ny + nh > maxBottom && canResize) {
                            nh = Math.max(minH, maxBottom - ny);
                        }
                    }
                }
            }

            if (hasTop) {
                const minTop = area.y;
                if (canResize && nh > area.height) {
                    nh = area.height;
                }
                if (ny < minTop) {
                    const oldBottom = ny + nh;
                    if (oldBottom >= area.y + area.height - 4 && canResize) {
                        ny = minTop;
                        nh = Math.max(minH, Math.min(area.height, oldBottom - minTop));
                    } else {
                        if (canMove) {
                            ny = minTop;
                        }
                        if (ny + nh > area.y + area.height && canResize) {
                            nh = Math.max(minH, area.y + area.height - ny);
                        }
                    }
                }
            }

            if (hasLeft) {
                const minLeft = area.x;
                if (canResize && nw > area.width) {
                    nw = area.width;
                }
                if (nx < minLeft) {
                    const oldRight = nx + nw;
                    if (oldRight >= area.x + area.width - 4 && canResize) {
                        nx = minLeft;
                        nw = Math.max(minW, Math.min(area.width, oldRight - minLeft));
                    } else {
                        if (canMove) {
                            nx = minLeft;
                        }
                        if (nx + nw > area.x + area.width && canResize) {
                            nw = Math.max(minW, area.x + area.width - nx);
                        }
                    }
                }
            }

            if (hasRight) {
                const maxRight = area.x + area.width;
                if (canResize && nw > area.width) {
                    nw = area.width;
                }
                if (nx + nw > maxRight) {
                    if (nx <= area.x + 4 && canResize) {
                        nw = Math.max(minW, maxRight - nx);
                    } else {
                        if (canMove) {
                            nx = Math.max(area.x, maxRight - nw);
                        }
                        if (nx + nw > maxRight && canResize) {
                            nw = Math.max(minW, maxRight - nx);
                        }
                    }
                }
            }
        }

        const rx = Math.round(nx);
        const ry = Math.round(ny);
        const rw = Math.round(nw);
        const rh = Math.round(nh);
        if (
            Math.abs(rx - g.x) >= 1 ||
            Math.abs(ry - g.y) >= 1 ||
            Math.abs(rw - g.width) >= 1 ||
            Math.abs(rh - g.height) >= 1
        ) {
            clamping.add(key);
            try {
                w.frameGeometry = { x: rx, y: ry, width: rw, height: rh };
            } finally {
                clamping.delete(key);
            }
        }
    }

    function clampAll() {
        const list = workspace.windowList();
        for (let i = 0; i < list.length; i += 1) {
            clampWindow(list[i]);
        }
    }

    function connectSignal(obj, name, fn) {
        if (obj && obj[name] && typeof obj[name].connect === "function") {
            obj[name].connect(fn);
        }
    }

    function hookWindow(w) {
        if (!w) {
            return;
        }
        if (isPanelWindow(w)) {
            connectSignal(w, "frameGeometryChanged", clampAll);
            connectSignal(w, "closed", clampAll);
            clampAll();
            return;
        }
        if (!w.normalWindow) {
            return;
        }
        const recheck = function () {
            clampWindow(w);
        };
        connectSignal(w, "maximizedChanged", recheck);
        connectSignal(w, "tileChanged", recheck);
        connectSignal(w, "interactiveMoveResizeFinished", recheck);
        connectSignal(w, "frameGeometryChanged", recheck);
        connectSignal(w, "outputChanged", recheck);
        connectSignal(w, "fullScreenChanged", recheck);
        clampWindow(w);
    }

    connectSignal(workspace, "windowAdded", hookWindow);
    connectSignal(workspace, "screensChanged", clampAll);
    connectSignal(workspace, "virtualScreenSizeChanged", clampAll);

    const existing = workspace.windowList();
    for (let i = 0; i < existing.length; i += 1) {
        hookWindow(existing[i]);
    }
})();
