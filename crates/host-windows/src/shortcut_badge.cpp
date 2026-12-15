// Render the in-stream badge without bringing up the host console or starting
// another Flutter engine. Use the console's own typeface and dark FlPalette.
#include <windows.h>
#include <d2d1.h>
#include <dwrite.h>
#include <wrl/client.h>

namespace {
using Microsoft::WRL::ComPtr;
using namespace D2D1;

// All badge labels consist of short, full-width Chinese strings. Use the
// packaged OpenType file directly, without installing a font on the desktop.
ComPtr<IDWriteFontFace> bundled_face(IDWriteFactory* factory, LPCWSTR path) {
    ComPtr<IDWriteFontFile> file;
    ComPtr<IDWriteFontFace> face;
    if (!path || FAILED(factory->CreateFontFileReference(path, nullptr, &file))) return face;
    BOOL supported = FALSE;
    DWRITE_FONT_FILE_TYPE type;
    DWRITE_FONT_FACE_TYPE family;
    UINT32 count;
    if (SUCCEEDED(file->Analyze(&supported, &type, &family, &count)) && supported && count) {
        IDWriteFontFile* files[] = {file.Get()};
        factory->CreateFontFace(family, 1, files, 0, DWRITE_FONT_SIMULATIONS_NONE, &face);
    }
    return face;
}

bool draw_badge(HDC dc, int width, int height, LPCWSTR path, LPCWSTR title, int state) {
    ComPtr<ID2D1Factory> factory;
    ComPtr<IDWriteFactory> text;
    ComPtr<ID2D1DCRenderTarget> canvas;
    ComPtr<ID2D1SolidColorBrush> brush;
    auto props = RenderTargetProperties(D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED), 96, 96);
    RECT rect = {0, 0, width, height};
    if (FAILED(D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, factory.GetAddressOf())) ||
        FAILED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory),
            reinterpret_cast<IUnknown**>(text.GetAddressOf()))) ||
        FAILED(factory->CreateDCRenderTarget(&props, &canvas)) ||
        FAILED(canvas->BindDC(dc, &rect)) ||
        FAILED(canvas->CreateSolidColorBrush(ColorF(0x1b1b1f), &brush))) return false;
    auto face = bundled_face(text.Get(), path);
    auto color = [&](UINT32 rgb, float opacity = 1.f) {
        brush->SetColor(ColorF(rgb, opacity));
        return brush.Get();
    };
    auto label = [&](LPCWSTR value, float center, float size, UINT32 rgb) {
        const auto n = static_cast<UINT32>(wcslen(value));
        UINT32 chars[12] = {};
        UINT16 indices[12] = {};
        if (face && n <= ARRAYSIZE(chars)) {
            for (UINT32 i = 0; i < n; ++i) chars[i] = value[i];
            if (SUCCEEDED(face->GetGlyphIndices(chars, n, indices))) {
                bool complete = true;
                for (UINT32 i = 0; i < n; ++i) complete &= indices[i] != 0;
                if (complete) {
                    DWRITE_GLYPH_RUN run = {face.Get(), size, n, indices, nullptr, nullptr, FALSE, 0};
                    canvas->DrawGlyphRun(Point2F(center - size * n / 2, 28.f + size * .37f),
                        &run, color(rgb), DWRITE_MEASURING_MODE_NATURAL);
                    return;
                }
            }
        }
        ComPtr<IDWriteTextFormat> font;
        if (SUCCEEDED(text->CreateTextFormat(L"Microsoft YaHei UI", nullptr, DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, L"zh-CN", &font))) {
            font->SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            font->SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            canvas->DrawText(value, n, font.Get(), RectF(center-60, 8, center+60, 48), color(rgb));
        }
    };

    // Eight transparent logical pixels around the 150 x 40 pill for its shadow.
    canvas->BeginDraw();
    canvas->Clear(ColorF(0, 0.f));
    canvas->SetTransform(Matrix3x2F::Scale(width / 166.f, height / 56.f));
    canvas->SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    for (int i = 5; i > 0; --i) {
        float r = static_cast<float>(i);
        canvas->FillRoundedRectangle(RoundedRect(RectF(8-r, 10-r, 158+r, 50+r), 20+r, 20+r),
            color(0x08080c, .014f * (6-i)));
    }
    const auto pill = RoundedRect(RectF(8.5f, 8.5f, 157.5f, 47.5f), 19.5f, 19.5f);
    canvas->FillRoundedRectangle(pill, color(0x1b1b1f, .98f));
    canvas->DrawRoundedRectangle(pill, color(0xf2f3f7, .16f));
    if (state == 2) {
        // Only displayed when Windows did not grant foreground activation.
        canvas->FillRoundedRectangle(RoundedRect(RectF(68, 12, 154, 44), 16, 16), color(0xf2a2c3));
        label(L"\u53d6\u6d88", 38, 14, 0xf4f5f8);
        label(title, 111, 14, 0x421629);
    } else {
        const auto center = Point2F(32, 28);
        UINT32 accent = state == 1 ? 0x82d3b0 : 0xf2a2c3;
        canvas->FillEllipse(Ellipse(center, 10, 10), color(accent, .15f));
        if (state == 1) {
            canvas->DrawLine(Point2F(27.5f, 28), Point2F(31, 31.5f), color(accent), 2.f);
            canvas->DrawLine(Point2F(30, 31.5f), Point2F(36.5f, 25), color(accent), 2.f);
        } else {
            canvas->FillEllipse(Ellipse(center, 4.5f, 4.5f), color(accent));
        }
        label(title, 96, 15, 0xf4f5f8);
    }
    return SUCCEEDED(canvas->EndDraw());
}
}

extern "C" BOOL flashlink_shortcut_badge(HWND hwnd, int width, int height,
                                         LPCWSTR path, LPCWSTR title, int state) {
    BITMAPINFO info = {};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    HDC dc = CreateCompatibleDC(nullptr);
    if (!dc) return FALSE;
    void* pixels;
    HBITMAP bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &pixels, nullptr, 0);
    BOOL success = FALSE;
    if (bitmap) {
        HGDIOBJ old = SelectObject(dc, bitmap);
        if (draw_badge(dc, width, height, path, title, state)) {
            POINT origin = {};
            SIZE size = {width, height};
            BLENDFUNCTION blend = {AC_SRC_OVER, 0, 255, AC_SRC_ALPHA};
            success = UpdateLayeredWindow(hwnd, nullptr, nullptr, &size, dc,
                &origin, 0, &blend, ULW_ALPHA);
        }
        SelectObject(dc, old);
        DeleteObject(bitmap);
    }
    DeleteDC(dc);
    return success;
}
