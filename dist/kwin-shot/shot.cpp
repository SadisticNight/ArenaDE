// SPDX-License-Identifier: GPL-2.0-or-later
#include <core/output.h>
#include <core/rendertarget.h>
#include <core/renderviewport.h>
#include <effect/effect.h>
#include <effect/effecthandler.h>
#include <effect/effectwindow.h>

#include <QDBusConnection>
#include <QDBusMessage>
#include <QDir>
#include <QFileInfo>
#include <QHash>
#include <QImage>
#include <QList>
#include <QPainter>
#include <QRect>
#include <QTimer>

#include <algorithm>

namespace KWin
{
namespace
{
enum class CaptureMode {
    Workspace,
    Area,
    ActiveWindow,
};

struct PendingCapture {
    CaptureMode mode = CaptureMode::Workspace;
    QRect area;
    QString outPath;
    QDBusMessage message;
};

struct CapturedScreen {
    QRect logicalGeo;
    QImage image;
};

QImage applyOutputTransform(const QImage &src, OutputTransform transform)
{
    const auto kind = transform.kind();
    if (kind == OutputTransform::Normal) {
        return src;
    }
    QTransform xf;
    switch (kind) {
    case OutputTransform::Rotate90:
        xf.rotate(-90);
        break;
    case OutputTransform::Rotate180:
        xf.rotate(180);
        break;
    case OutputTransform::Rotate270:
        xf.rotate(-270);
        break;
    case OutputTransform::FlipX:
        xf.scale(-1, 1);
        break;
    case OutputTransform::FlipX90:
        xf.scale(-1, 1);
        xf.rotate(-90);
        break;
    case OutputTransform::FlipX180:
        xf.scale(-1, 1);
        xf.rotate(180);
        break;
    case OutputTransform::FlipX270:
        xf.scale(-1, 1);
        xf.rotate(-270);
        break;
    default:
        return src;
    }
    return src.transformed(xf);
}
} // namespace

class ShotEffect final : public Effect
{
    Q_OBJECT
    Q_CLASSINFO("D-Bus Interface", "org.arenade.KWinShot")

public:
    ShotEffect()
    {
        m_timeout.setSingleShot(true);
        m_timeout.setInterval(2000);
        connect(&m_timeout, &QTimer::timeout, this, [this] { failAllPending(); });

        auto bus = QDBusConnection::sessionBus();
        bus.registerObject(QStringLiteral("/Shot"), this, QDBusConnection::ExportScriptableSlots);
        bus.registerService(QStringLiteral("org.arenade.KWinShot"));
    }

    ~ShotEffect() override
    {
        failAllPending();
        auto bus = QDBusConnection::sessionBus();
        bus.unregisterObject(QStringLiteral("/Shot"));
        bus.unregisterService(QStringLiteral("org.arenade.KWinShot"));
    }

    bool isActive() const override
    {
        return !m_pending.isEmpty();
    }

    void paintScreen(const RenderTarget &renderTarget,
                     const RenderViewport &viewport,
                     int mask,
                     const Region &deviceRegion,
                     LogicalOutput *screen) override
    {
        effects->paintScreen(renderTarget, viewport, mask, deviceRegion, screen);
        if (m_pending.isEmpty() || !screen) {
            return;
        }

        QImage *targetImg = renderTarget.image();
        if (!targetImg || targetImg->isNull()) {
            failAllPending();
            return;
        }

        const QImage oriented = applyOutputTransform(targetImg->copy(), renderTarget.transform());
        m_frames.insert(screen, CapturedScreen{QRect(screen->geometry()), oriented});

        const QList<LogicalOutput *> allScreens = effects->screens();
        for (LogicalOutput *s : allScreens) {
            if (s && !m_frames.contains(s)) {
                return;
            }
        }
        completePending(allScreens);
    }

public Q_SLOTS:
    Q_SCRIPTABLE bool CaptureWorkspace(const QString &outPath, const QDBusMessage &message)
    {
        return enqueueCapture(CaptureMode::Workspace, {}, outPath, message);
    }

    Q_SCRIPTABLE bool CaptureArea(int x, int y, int w, int h, const QString &outPath, const QDBusMessage &message)
    {
        if (w <= 0 || h <= 0) {
            return false;
        }
        return enqueueCapture(CaptureMode::Area, QRect(x, y, w, h), outPath, message);
    }

    Q_SCRIPTABLE bool CaptureActiveWindow(const QString &outPath, const QDBusMessage &message)
    {
        return enqueueCapture(CaptureMode::ActiveWindow, {}, outPath, message);
    }

private:
    bool enqueueCapture(CaptureMode mode, const QRect &area, const QString &outPath, const QDBusMessage &message)
    {
        if (outPath.isEmpty()) {
            return false;
        }
        message.setDelayedReply(true);
        m_pending.append(PendingCapture{mode, area, outPath, message});
        m_timeout.start();
        effects->addRepaintFull();
        return false;
    }

    void failAllPending()
    {
        m_timeout.stop();
        m_frames.clear();
        const auto requests = std::exchange(m_pending, {});
        for (const auto &req : requests) {
            QDBusConnection::sessionBus().send(req.message.createReply(false));
        }
    }

    void completePending(const QList<LogicalOutput *> &allScreens)
    {
        m_timeout.stop();
        const auto frames = std::exchange(m_frames, {});
        const auto requests = std::exchange(m_pending, {});
        if (requests.isEmpty()) {
            return;
        }

        QRect workspaceBounds;
        for (LogicalOutput *s : allScreens) {
            if (s && frames.contains(s)) {
                workspaceBounds = workspaceBounds.united(frames.value(s).logicalGeo);
            }
        }
        if (workspaceBounds.isEmpty()) {
            for (const auto &req : requests) {
                QDBusConnection::sessionBus().send(req.message.createReply(false));
            }
            return;
        }

        // Fast single-output path preserving exact backing pixels (including HiDPI scale).
        QImage full;
        qreal scaleX = 1.0;
        qreal scaleY = 1.0;
        if (frames.size() == 1) {
            const CapturedScreen single = frames.constBegin().value();
            full = single.image;
            if (single.logicalGeo.width() > 0 && single.logicalGeo.height() > 0) {
                scaleX = static_cast<qreal>(full.width()) / single.logicalGeo.width();
                scaleY = static_cast<qreal>(full.height()) / single.logicalGeo.height();
            }
        } else {
            full = QImage(workspaceBounds.size(), QImage::Format_ARGB32_Premultiplied);
            full.fill(Qt::transparent);
            QPainter painter(&full);
            for (auto it = frames.constBegin(); it != frames.constEnd(); ++it) {
                const QRect targetRect = it.value().logicalGeo.translated(-workspaceBounds.topLeft());
                painter.drawImage(targetRect, it.value().image);
            }
        }

        const QRect activeWinGeo = effects->activeWindow()
                                       ? QRect(effects->activeWindow()->frameGeometry().toAlignedRect())
                                       : QRect();

        for (const auto &req : requests) {
            QImage outImg;
            if (req.mode == CaptureMode::Workspace) {
                outImg = full;
            } else {
                QRect logicalCrop = req.mode == CaptureMode::ActiveWindow && !activeWinGeo.isEmpty()
                                        ? activeWinGeo
                                        : req.area;
                if (logicalCrop.isEmpty()) {
                    outImg = full;
                } else {
                    const QRect rel = logicalCrop.translated(-workspaceBounds.topLeft());
                    const QRect scaled(qRound(rel.x() * scaleX),
                                       qRound(rel.y() * scaleY),
                                       std::max(1, qRound(rel.width() * scaleX)),
                                       std::max(1, qRound(rel.height() * scaleY)));
                    const QRect clamped = scaled.intersected(full.rect());
                    outImg = clamped.isEmpty() ? QImage() : full.copy(clamped);
                }
            }

            bool saved = false;
            if (!outImg.isNull()) {
                QDir().mkpath(QFileInfo(req.outPath).absolutePath());
                saved = outImg.save(req.outPath, "PNG");
            }
            QDBusConnection::sessionBus().send(req.message.createReply(saved));
        }
    }

    QList<PendingCapture> m_pending;
    QHash<LogicalOutput *, CapturedScreen> m_frames;
    QTimer m_timeout;
};

KWIN_EFFECT_FACTORY_SUPPORTED(ShotEffect, "metadata.json", return true;)
} // namespace KWin

#include "shot.moc"
