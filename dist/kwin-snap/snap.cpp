// SPDX-License-Identifier: GPL-2.0-or-later
#include <effect/effect.h>
#include <input.h>
#include <input_event.h>
#include <input_event_spy.h>
#include <window.h>
#include <workspace.h>

#include <KDecoration3/Decoration>
#include <KDecoration3/DecorationButton>
#include <QApplication>
#include <QDBusConnection>
#include <QKeyEvent>
#include <QMouseEvent>
#include <QPointer>
#include <QTimer>
#include <QToolButton>
#include <QVector>
#include <QWidget>

#include <initializer_list>
#include <iterator>

namespace KWin
{
namespace
{
constexpr int gridUnits = 12;
constexpr int previewWidth = 98;
constexpr int previewHeight = 64;
constexpr int spacing = 10;
constexpr int columns = 3;

constexpr int dragThumbWidth = 84;
constexpr int dragThumbHeight = 54;
constexpr int dragPadX = 14;
constexpr int dragPadY = 12;
constexpr int dragGap = 12;

const std::initializer_list<QRect> layouts[] = {
    // 1. 50 / 50
    {{0, 0, 6, 12}, {6, 0, 6, 12}},
    // 2. 67 / 33
    {{0, 0, 8, 12}, {8, 0, 4, 12}},
    // 3. 50 + right split
    {{0, 0, 6, 12}, {6, 0, 6, 6}, {6, 6, 6, 6}},
    // 4. 2x2 grid
    {{0, 0, 6, 6}, {6, 0, 6, 6}, {0, 6, 6, 6}, {6, 6, 6, 6}},
    // 5. 3 equal columns
    {{0, 0, 4, 12}, {4, 0, 4, 12}, {8, 0, 4, 12}},
    // 6. 25 / 50 / 25
    {{0, 0, 3, 12}, {3, 0, 6, 12}, {9, 0, 3, 12}},
};

// Maximize hover has its own compact gallery; the top-edge drag bar keeps layouts.
const std::initializer_list<QRect> hoverLayouts[] = {
    {{0, 0, 6, 12}, {6, 0, 6, 12}},
    {{0, 0, 8, 12}, {8, 0, 4, 12}},
    {{0, 0, 6, 12}, {6, 0, 6, 12}},
    {{0, 0, 8, 12}, {8, 0, 4, 12}},
    {{0, 0, 4, 12}, {4, 0, 4, 12}, {8, 0, 4, 12}},
    {{0, 0, 6, 12}, {6, 0, 6, 6}, {6, 6, 6, 6}},
    {{0, 0, 6, 6}, {6, 0, 6, 6}, {0, 6, 6, 6}, {6, 6, 6, 6}},
    {{0, 0, 3, 12}, {3, 0, 6, 12}, {9, 0, 3, 12}},
};

QRect cellGeometry(const QRect &cell, const QSizeF &size)
{
    const auto x = [&size](int units) { return qRound(units * size.width() / gridUnits); };
    const auto y = [&size](int units) { return qRound(units * size.height() / gridUnits); };
    return {x(cell.x()), y(cell.y()),
            x(cell.x() + cell.width()) - x(cell.x()),
            y(cell.y() + cell.height()) - y(cell.y())};
}

QColor mix(const QColor &background, const QColor &foreground, qreal amount)
{
    return QColor::fromRgbF(background.redF() * (1 - amount) + foreground.redF() * amount,
                            background.greenF() * (1 - amount) + foreground.greenF() * amount,
                            background.blueF() * (1 - amount) + foreground.blueF() * amount);
}

struct DragZone
{
    QToolButton *button = nullptr;
    QRect cell;
};
}

class SnapEffect final : public Effect, private InputEventSpy
{
    Q_OBJECT
    Q_CLASSINFO("D-Bus Interface", "org.arenade.KWinSnap")
public:
    SnapEffect()
        : m_popup(nullptr, Qt::Tool | Qt::FramelessWindowHint | Qt::WindowDoesNotAcceptFocus)
        , m_dragBar(nullptr, Qt::Tool | Qt::FramelessWindowHint | Qt::WindowDoesNotAcceptFocus)
        , m_preview(nullptr, Qt::Tool | Qt::FramelessWindowHint | Qt::WindowDoesNotAcceptFocus)
    {
        const QPalette palette = m_popup.palette();
        const QColor background = palette.color(QPalette::Window);
        const QColor text = palette.color(QPalette::WindowText);
        const QColor border = mix(background, text, 0.38);
        const QColor idleFill = mix(background, text, 0.16);
        const QColor highlight = palette.color(QPalette::Highlight);
        QColor previewFill = highlight;
        previewFill.setAlpha(72);

        m_popup.setAttribute(Qt::WA_ShowWithoutActivating);
        m_popup.setAutoFillBackground(true);
        m_popup.setObjectName(QStringLiteral("ArenaDESnapLayouts"));
        m_popup.setStyleSheet(QStringLiteral(
            "QWidget#ArenaDESnapLayouts { background: palette(window); border: 1px solid %1; border-radius: 8px; }"
            "QToolButton { background: %2; border: 1px solid %1; border-radius: 3px; }"
            "QToolButton:hover { background: palette(highlight); border-color: palette(highlight); }")
                                  .arg(border.name(), idleFill.name()));
        // Preserved maximize gallery construction for reuse in later task-manager work.
/*
        m_popup.setFixedSize(columns * (previewWidth + spacing) + spacing,
                             ((std::size(layouts) + columns - 1) / columns) * (previewHeight + spacing) + spacing);

        int index = 0;
        for (const auto &layout : layouts) {
            const QPoint origin(spacing + index % columns * (previewWidth + spacing),
                                spacing + index / columns * (previewHeight + spacing));
            int zone = 0;
            for (const QRect &cell : layout) {
                auto *button = new QToolButton(&m_popup);
                button->setFocusPolicy(Qt::NoFocus);
                button->setAccessibleName(tr("Layout %1, zone %2").arg(index + 1).arg(++zone));
                button->setGeometry(cellGeometry(cell, {previewWidth, previewHeight})
                                        .adjusted(1, 1, -1, -1).translated(origin));
                connect(button, &QToolButton::clicked, this, [this, cell] { placeWindow(cell); });
            }
            ++index;
        }

*/
        m_popup.setFixedSize(columns * (previewWidth + spacing) + spacing,
                             ((std::size(hoverLayouts) + columns - 1) / columns) * (previewHeight + spacing) + spacing);

        int index = 0;
        for (const auto &layout : hoverLayouts) {
            const QPoint origin(spacing + index % columns * (previewWidth + spacing),
                                spacing + index / columns * (previewHeight + spacing));
            int zone = 0;
            for (const QRect &cell : layout) {
                auto *button = new QToolButton(&m_popup);
                button->setFocusPolicy(Qt::NoFocus);
                button->setAccessibleName(tr("Layout %1, zone %2").arg(index + 1).arg(++zone));
                button->setGeometry(cellGeometry(cell, {previewWidth, previewHeight})
                                        .adjusted(1, 1, -1, -1).translated(origin));
                connect(button, &QToolButton::clicked, this, [this, cell] { placeWindow(cell); });
            }
            ++index;
        }

        const int layoutCount = static_cast<int>(std::size(layouts));
        m_dragBar.setAttribute(Qt::WA_ShowWithoutActivating);
        m_dragBar.setAutoFillBackground(true);
        m_dragBar.setObjectName(QStringLiteral("ArenaDEDragSnapBar"));
        m_dragBar.setStyleSheet(QStringLiteral(
            "QWidget#ArenaDEDragSnapBar { background: palette(window); border: 1px solid %1; border-radius: 10px; }"
            "QToolButton { background: %2; border: 1px solid %1; border-radius: 4px; }"
            "QToolButton:checked, QToolButton:hover { background: palette(highlight); border-color: palette(highlight); }")
                                    .arg(border.name(), idleFill.name()));
        m_dragBar.setFixedSize(dragPadX * 2 + layoutCount * dragThumbWidth + (layoutCount - 1) * dragGap,
                               dragPadY * 2 + dragThumbHeight);

        int dragIndex = 0;
        for (const auto &layout : layouts) {
            const QPoint origin(dragPadX + dragIndex * (dragThumbWidth + dragGap), dragPadY);
            for (const QRect &cell : layout) {
                auto *button = new QToolButton(&m_dragBar);
                button->setFocusPolicy(Qt::NoFocus);
                button->setCheckable(true);
                button->setAttribute(Qt::WA_TransparentForMouseEvents);
                button->setGeometry(cellGeometry(cell, {dragThumbWidth, dragThumbHeight})
                                        .adjusted(1, 1, -1, -1)
                                        .translated(origin));
                m_dragZones.push_back({button, cell});
            }
            ++dragIndex;
        }

        m_preview.setAttribute(Qt::WA_ShowWithoutActivating);
        m_preview.setAttribute(Qt::WA_TranslucentBackground);
        m_preview.setAttribute(Qt::WA_TransparentForMouseEvents);
        m_preview.setObjectName(QStringLiteral("ArenaDESnapPreview"));
        m_preview.setStyleSheet(QStringLiteral(
            "QWidget#ArenaDESnapPreview { background: rgba(%1, %2, %3, 72); border: 2px solid %4; border-radius: 8px; }")
                                    .arg(previewFill.red())
                                    .arg(previewFill.green())
                                    .arg(previewFill.blue())
                                    .arg(highlight.name()));

        m_hover.setSingleShot(true);
        m_hover.setInterval(450);
        connect(&m_hover, &QTimer::timeout, this, [this] { openForButton(m_hoveredButton); });
        m_expiry.setSingleShot(true);
        m_expiry.setTimerType(Qt::PreciseTimer);
        m_expiry.setInterval(5000);
        connect(&m_expiry, &QTimer::timeout, this, &SnapEffect::dismiss);
        qApp->installEventFilter(this);
        input()->installInputEventSpy(this);
        auto bus = QDBusConnection::sessionBus();
        bus.registerObject(QStringLiteral("/Snap"), this, QDBusConnection::ExportScriptableSlots);
        bus.registerService(QStringLiteral("org.arenade.KWinSnap"));
    }

    ~SnapEffect() override
    {
        input()->uninstallInputEventSpy(this);
        qApp->removeEventFilter(this);
        auto bus = QDBusConnection::sessionBus();
        bus.unregisterObject(QStringLiteral("/Snap"));
        bus.unregisterService(QStringLiteral("org.arenade.KWinSnap"));
    }

public Q_SLOTS:
    Q_SCRIPTABLE bool ShowActive()
    {
        Window *window = workspace()->activeWindow();
        if (!window || !window->isNormalWindow() || !window->isMovable()
            || !window->isResizable() || workspace()->moveResizeWindow()) {
            return false;
        }
        // Client-decorated windows and the global shortcut share the compositor popup.
        const QRect frame = window->frameGeometry().toAlignedRect();
        return openForWindow(window, QRect(frame.right() - 92, frame.top(), 46, 32));
    }

protected:
    bool eventFilter(QObject *object, QEvent *event) override
    {
        if (m_popup.isVisible() && event->type() == QEvent::KeyPress
            && static_cast<QKeyEvent *>(event)->key() == Qt::Key_Escape) {
            dismiss();
            return true;
        }
        if (event->type() == QEvent::MouseButtonPress || event->type() == QEvent::MouseButtonDblClick) {
            const auto *mouse = static_cast<QMouseEvent *>(event);
            auto *button = m_hoveredButton.data();
            if (button && object == button->decoration() && mouse->button() == Qt::RightButton
                && button->geometry().contains(mouse->position()) && button->isEnabled()) {
                QMetaObject::invokeMethod(this, [this, target = QPointer(button)] {
                    openForButton(target);
                }, Qt::QueuedConnection);
                event->accept();
                return true;
            }
        }

        if (event->type() == QEvent::HoverEnter || event->type() == QEvent::HoverLeave) {
            auto *button = qobject_cast<KDecoration3::DecorationButton *>(object);
            if (!button || button->type() != KDecoration3::DecorationButtonType::Maximize) {
                return false;
            }
            if (event->type() == QEvent::HoverEnter) {
                m_hoveredButton = button;
                if (!m_popup.isVisible()) {
                    m_hover.start();
                }
            } else if (m_hoveredButton == button) {
                m_hover.stop();
                m_hoveredButton.clear();
            }
        }
        return false;
    }

private:
    void pointerMotion(PointerMotionEvent *event) override
    {
        Window *moving = workspace()->moveResizeWindow();
        if (!moving || !moving->isInteractiveMove() || !moving->isMovable() || !moving->isResizable()) {
            if (m_dragBar.isVisible() || m_preview.isVisible()) {
                dismissDragBar();
            }
            return;
        }

        dismiss();
        m_hover.stop();
        const QRect area = workspace()->clientArea(MaximizeArea, moving).toRect();
        if (area.width() < m_dragBar.width() || area.height() < m_dragBar.height()) {
            return;
        }

        const QPoint pos = event->position.toPoint();
        const int triggerLeft = area.left() + qRound(area.width() * 0.22);
        const int triggerRight = area.right() - qRound(area.width() * 0.22);
        const bool inTrigger = pos.y() <= area.top() + 28 && pos.x() >= triggerLeft && pos.x() <= triggerRight;

        if (!m_dragBar.isVisible()) {
            if (!inTrigger) {
                return;
            }
            const int x = area.left() + (area.width() - m_dragBar.width()) / 2;
            const int y = area.top() + 8;
            m_dragBar.move(x, y);
            m_dragBar.show();
        }

        if (pos.y() > m_dragBar.geometry().bottom() + 48) {
            dismissDragBar();
            return;
        }

        const QPoint localPos = pos - m_dragBar.pos();
        QRect hoveredCell;
        for (const DragZone &zone : m_dragZones) {
            const bool hit = zone.button->geometry().contains(localPos);
            zone.button->setChecked(hit);
            if (hit) {
                hoveredCell = zone.cell;
            }
        }

        m_hoveredDragCell = hoveredCell;
        if (hoveredCell.isValid()) {
            const QRect targetRect = cellGeometry(hoveredCell, area.size()).translated(area.topLeft());
            m_preview.setGeometry(targetRect);
            if (!m_preview.isVisible()) {
                m_preview.show();
            }
            m_dragBar.raise();
        } else {
            m_preview.hide();
        }
    }

    void pointerButton(PointerButtonEvent *event) override
    {
        if (event->state == PointerButtonState::Pressed) {
            m_hover.stop();
            if (!m_popup.geometry().contains(event->position.toPoint())) {
                dismiss();
            }
        } else if (event->state == PointerButtonState::Released && m_dragBar.isVisible()) {
            Window *moving = workspace()->moveResizeWindow();
            const QRect cell = m_hoveredDragCell;
            dismissDragBar();
            if (moving && cell.isValid()) {
                const QPointer<Window> target(moving);
                QMetaObject::invokeMethod(
                    this,
                    [this, target, cell] { placeTargetWindow(target, cell); },
                    Qt::QueuedConnection);
            }
        }
    }

    void touchDown(TouchDownEvent *event) override
    {
        m_hover.stop();
        if (!m_popup.geometry().contains(event->pos.toPoint())) {
            dismiss();
        }
    }

    void openForButton(KDecoration3::DecorationButton *button)
    {
        if (!button || !button->isHovered() || !button->isEnabled()
            || workspace()->moveResizeWindow()) {
            return;
        }

        Window *window = nullptr;
        for (auto *candidate : workspace()->windows()) {
            if (candidate->decoration() == button->decoration()) {
                window = candidate;
                break;
            }
        }
        if (!window || !window->isMovable() || !window->isResizable()) {
            return;
        }

        button->decoration()->requestHideToolTip();
        const QRect anchor = button->geometry().translated(window->pos()).toAlignedRect();
        openForWindow(window, anchor);
    }

    bool openForWindow(Window *window, const QRect &anchor)
    {
        const QRect area = workspace()->clientArea(MaximizeArea, window).toRect();
        if (area.width() < m_popup.width() || area.height() < m_popup.height()) {
            return false;
        }
        const int x = qBound(area.left(), anchor.right() - m_popup.width() + 1,
                             area.right() - m_popup.width() + 1);
        const int below = anchor.bottom() + 1;
        const int above = anchor.top() - m_popup.height();
        const int y = below + m_popup.height() <= area.bottom() + 1 ? qMax(area.top(), below) : above;
        if (y < area.top()) {
            return false;
        }
        dismiss();
        dismissDragBar();
        m_hover.stop();
        m_target = window;
        m_targetClosed = connect(window, &Window::closed, this, &SnapEffect::dismiss);
        m_popup.move(x, y);
        m_popup.show();
        m_expiry.start();
        return true;
    }

    void dismiss()
    {
        m_expiry.stop();
        m_popup.hide();
        disconnect(m_targetClosed);
        m_target.clear();
    }

    void dismissDragBar()
    {
        m_dragBar.hide();
        m_preview.hide();
        m_hoveredDragCell = QRect();
        for (const DragZone &zone : m_dragZones) {
            zone.button->setChecked(false);
        }
    }

    void placeWindow(const QRect &cell)
    {
        const auto window = m_target;
        dismiss();
        placeTargetWindow(window, cell);
    }

    void placeTargetWindow(const QPointer<Window> &window, const QRect &cell)
    {
        if (!window || !window->isMovable() || !window->isResizable()) {
            return;
        }
        const RectF area = workspace()->clientArea(MaximizeArea, window);
        const QRect rect = cellGeometry(cell, {area.width(), area.height()});
        window->requestTile(nullptr);
        window->setMaximize(false, false);
        window->moveResize(RectF(QRectF(rect).translated(area.topLeft())));
    }

    QWidget m_popup;
    QWidget m_dragBar;
    QWidget m_preview;
    QVector<DragZone> m_dragZones;
    QRect m_hoveredDragCell;
    QTimer m_hover;
    QTimer m_expiry;
    QPointer<KDecoration3::DecorationButton> m_hoveredButton;
    QPointer<Window> m_target;
    QMetaObject::Connection m_targetClosed;
};

KWIN_EFFECT_FACTORY_SUPPORTED(SnapEffect, "metadata.json", return input() != nullptr;)
}

#include "snap.moc"
