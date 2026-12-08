<#
.SYNOPSIS
    Generates FlashLink H1 raster PNG and Windows multi-resolution ICO assets
    matching the master SVGs in design/icon/.
#>
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Add-Type -AssemblyName System.Drawing

$Root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path

function New-RoundedRectPath([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $r * 2.0
    $path.AddArc($x, $y, $d, $d, 180, 90)
    $path.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $path.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $path.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    return $path
}

function Render-H1Bitmap {
    param(
        [int]$Size,
        [ValidateSet('tile', 'tray', 'adaptive-fg', 'glyph')]
        [string]$Kind
    )

    # Render at 4x supersampling (min 512px) then downsample cleanly with HighQualityBicubic.
    $super = [Math]::Max(512, $Size * 4)
    $hi = New-Object System.Drawing.Bitmap($super, $super, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($hi)
    try {
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
        $g.Clear([System.Drawing.Color]::Transparent)

        $g.ScaleTransform($super / 1024.0, $super / 1024.0)

        if ($Kind -eq 'tile') {
            $isSmall = $Size -le 32
            $tilePath = New-RoundedRectPath 0 0 1024 1024 246
            $bgBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
                (New-Object System.Drawing.PointF(0, 0)),
                (New-Object System.Drawing.PointF(1024, 1024)),
                [System.Drawing.ColorTranslator]::FromHtml('#FFF9FC'),
                [System.Drawing.ColorTranslator]::FromHtml('#F6FAFF')
            )
            $g.FillPath($bgBrush, $tilePath)
            $bgBrush.Dispose()
            $tilePath.Dispose()

            $borderWidth = if ($isSmall) { 12.0 } else { 8.0 }
            $borderInset = $borderWidth / 2.0
            $borderAlpha = if ($isSmall) { 46 } else { 36 }
            $borderPath = New-RoundedRectPath $borderInset $borderInset (1024.0 - $borderWidth) (1024.0 - $borderWidth) (246.0 - $borderInset)
            $borderPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb($borderAlpha, 130, 145, 190), $borderWidth)
            $g.DrawPath($borderPen, $borderPath)
            $borderPen.Dispose()
            $borderPath.Dispose()
        }

        $scale = switch ($Kind) {
            'tray'        { 1.08 }
            'adaptive-fg' { 0.70 }
            default       { 1.00 }
        }
        $strokeWidth = switch ($Kind) {
            'tray'        { 110.0 }
            'adaptive-fg' { 92.0 }
            default       { if ($Size -le 32) { 106.0 } else { 92.0 } }
        }

        $state = $g.Save()
        $g.TranslateTransform(512.0, 512.0)
        $g.ScaleTransform($scale, $scale)
        $g.TranslateTransform(-512.0, -512.0)

        $pinkBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
            (New-Object System.Drawing.PointF(200, 140)),
            (New-Object System.Drawing.PointF(680, 640)),
            [System.Drawing.ColorTranslator]::FromHtml('#FAACC9'),
            [System.Drawing.ColorTranslator]::FromHtml('#E0669A')
        )
        $blueBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
            (New-Object System.Drawing.PointF(340, 380)),
            (New-Object System.Drawing.PointF(820, 880)),
            [System.Drawing.ColorTranslator]::FromHtml('#90C2F9'),
            [System.Drawing.ColorTranslator]::FromHtml('#4A8BE0')
        )

        $pinkPen = New-Object System.Drawing.Pen($pinkBrush, $strokeWidth)
        $pinkPen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
        $pinkPen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
        $pinkPen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round

        $bluePen = New-Object System.Drawing.Pen($blueBrush, $strokeWidth)
        $bluePen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
        $bluePen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
        $bluePen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round

        $pinkPath = New-Object System.Drawing.Drawing2D.GraphicsPath
        $pinkPath.AddLines([System.Drawing.PointF[]]@(
            (New-Object System.Drawing.PointF(568, 166)),
            (New-Object System.Drawing.PointF(242, 594)),
            (New-Object System.Drawing.PointF(522, 594))
        ))
        $g.DrawPath($pinkPen, $pinkPath)

        $bluePath = New-Object System.Drawing.Drawing2D.GraphicsPath
        $bluePath.AddLines([System.Drawing.PointF[]]@(
            (New-Object System.Drawing.PointF(502, 430)),
            (New-Object System.Drawing.PointF(782, 430)),
            (New-Object System.Drawing.PointF(456, 858))
        ))
        $g.DrawPath($bluePen, $bluePath)

        $pinkPath.Dispose(); $bluePath.Dispose()
        $pinkPen.Dispose(); $bluePen.Dispose()
        $pinkBrush.Dispose(); $blueBrush.Dispose()
        $g.Restore($state)
    } finally {
        $g.Dispose()
    }

    if ($super -eq $Size) {
        return $hi
    }

    $out = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $og = [System.Drawing.Graphics]::FromImage($out)
    try {
        $og.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $og.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
        $og.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $og.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
        $og.Clear([System.Drawing.Color]::Transparent)
        $og.DrawImage($hi, (New-Object System.Drawing.Rectangle(0, 0, $Size, $Size)))
    } finally {
        $og.Dispose()
        $hi.Dispose()
    }
    return $out
}

function Convert-BitmapToPngBytes([System.Drawing.Bitmap]$Bitmap) {
    $ms = New-Object System.IO.MemoryStream
    try {
        $Bitmap.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        return ,$ms.ToArray()
    } finally {
        $ms.Dispose()
    }
}

function Convert-BitmapToDibBytes([System.Drawing.Bitmap]$Bitmap) {
    $w = $Bitmap.Width
    $h = $Bitmap.Height
    $andStride = [int]([Math]::Ceiling($w / 32.0) * 4)
    $xorSize = $w * $h * 4
    $andSize = $andStride * $h

    $ms = New-Object System.IO.MemoryStream
    $bw = New-Object System.IO.BinaryWriter($ms)
    try {
        # BITMAPINFOHEADER (40 bytes)
        $bw.Write([uint32]40)                 # biSize
        $bw.Write([int32]$w)                  # biWidth
        $bw.Write([int32]($h * 2))            # biHeight (XOR + AND)
        $bw.Write([uint16]1)                  # biPlanes
        $bw.Write([uint16]32)                 # biBitCount (32-bit BGRA)
        $bw.Write([uint32]0)                  # biCompression (BI_RGB)
        $bw.Write([uint32]($xorSize + $andSize)) # biSizeImage
        $bw.Write([int32]0)                   # biXPelsPerMeter
        $bw.Write([int32]0)                   # biYPelsPerMeter
        $bw.Write([uint32]0)                  # biClrUsed
        $bw.Write([uint32]0)                  # biClrImportant

        # Bottom-up BGRA pixels
        for ($y = $h - 1; $y -ge 0; $y--) {
            for ($x = 0; $x -lt $w; $x++) {
                $px = $Bitmap.GetPixel($x, $y)
                $bw.Write([byte]$px.B)
                $bw.Write([byte]$px.G)
                $bw.Write([byte]$px.R)
                $bw.Write([byte]$px.A)
            }
        }

        # Bottom-up 1-bit AND mask (1 = transparent where alpha == 0)
        $andMask = New-Object byte[] $andSize
        for ($y = $h - 1; $y -ge 0; $y--) {
            $rowOffset = ($h - 1 - $y) * $andStride
            for ($x = 0; $x -lt $w; $x++) {
                if ($Bitmap.GetPixel($x, $y).A -eq 0) {
                    $byteIdx = $rowOffset + [int]([Math]::Floor($x / 8))
                    $bitMask = [byte](0x80 -shr ($x % 8))
                    $andMask[$byteIdx] = $andMask[$byteIdx] -bor $bitMask
                }
            }
        }
        $bw.Write($andMask)
        $bw.Flush()
        return ,$ms.ToArray()
    } finally {
        $bw.Dispose()
        $ms.Dispose()
    }
}

function Write-IcoFile {
    param(
        [string]$Path,
        [int[]]$Sizes,
        [string]$Kind
    )

    $dir = Split-Path -Parent $Path
    New-Item -ItemType Directory -Force -Path $dir | Out-Null

    $entries = @()
    foreach ($sz in $Sizes) {
        $bmp = Render-H1Bitmap -Size $sz -Kind $Kind
        try {
            # Use standard 32-bit DIB for <= 48px (universal Win32/tray support) and PNG for >= 64px.
            $bytes = if ($sz -le 48) { Convert-BitmapToDibBytes $bmp } else { Convert-BitmapToPngBytes $bmp }
            $entries += [PSCustomObject]@{ Size = $sz; Bytes = $bytes }
        } finally {
            $bmp.Dispose()
        }
    }

    $fs = [System.IO.File]::Open($Path, [System.IO.FileMode]::Create, [System.IO.FileAccess]::Write)
    $bw = New-Object System.IO.BinaryWriter($fs)
    try {
        # ICONDIR header (6 bytes)
        $bw.Write([uint16]0)                 # idReserved
        $bw.Write([uint16]1)                 # idType (1 = icon)
        $bw.Write([uint16]$entries.Count)    # idCount

        $offset = 6 + (16 * $entries.Count)
        foreach ($entry in $entries) {
            $dimByte = if ($entry.Size -ge 256) { [byte]0 } else { [byte]$entry.Size }
            $bw.Write($dimByte)              # bWidth
            $bw.Write($dimByte)              # bHeight
            $bw.Write([byte]0)               # bColorCount
            $bw.Write([byte]0)               # bReserved
            $bw.Write([uint16]1)             # wPlanes
            $bw.Write([uint16]32)            # wBitCount
            $bw.Write([uint32]$entry.Bytes.Length)
            $bw.Write([uint32]$offset)
            $offset += $entry.Bytes.Length
        }
        foreach ($entry in $entries) {
            [byte[]]$payload = $entry.Bytes
            $bw.Write($payload)
        }
    } finally {
        $bw.Dispose()
        $fs.Dispose()
    }
    Write-Host "Wrote ICO: $Path ($($entries.Count) frames)"
}

function Write-PngFile {
    param(
        [string]$Path,
        [int]$Size,
        [string]$Kind
    )
    $dir = Split-Path -Parent $Path
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $bmp = Render-H1Bitmap -Size $Size -Kind $Kind
    try {
        $bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $bmp.Dispose()
    }
    Write-Host "Wrote PNG: $Path (${Size}x${Size})"
}

function Write-BannerFile {
    param(
        [string]$Path,
        [int]$Width = 320,
        [int]$Height = 180
    )

    # Android TV banner: brand plate, the H1 glyph and the FlashLink wordmark.
    $super = 4
    $hi = New-Object System.Drawing.Bitmap(($Width * $super), ($Height * $super), [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($hi)
    $fonts = New-Object System.Drawing.Text.PrivateFontCollection
    try {
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
        $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit

        $bgBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
            (New-Object System.Drawing.PointF(0, 0)),
            (New-Object System.Drawing.PointF($hi.Width, $hi.Height)),
            [System.Drawing.ColorTranslator]::FromHtml('#FFF9FC'),
            [System.Drawing.ColorTranslator]::FromHtml('#F6FAFF')
        )
        $g.FillRectangle($bgBrush, 0, 0, $hi.Width, $hi.Height)
        $bgBrush.Dispose()

        $glyphSize = 104 * $super
        $glyph = Render-H1Bitmap -Size $glyphSize -Kind 'glyph'
        try {
            $g.DrawImage($glyph, [int](($hi.Width - $glyphSize) / 2), (18 * $super), $glyphSize, $glyphSize)
        } finally {
            $glyph.Dispose()
        }

        $fonts.AddFontFile((Join-Path $Root 'apps\flashlink\fonts\IBMPlexSansSC-SemiBold.otf'))
        $font = New-Object System.Drawing.Font($fonts.Families[0], [float](30 * $super),
            [System.Drawing.FontStyle]::Regular, [System.Drawing.GraphicsUnit]::Pixel)
        $ink = New-Object System.Drawing.SolidBrush([System.Drawing.ColorTranslator]::FromHtml('#232429'))
        $format = New-Object System.Drawing.StringFormat
        try {
            $format.Alignment = [System.Drawing.StringAlignment]::Center
            $format.LineAlignment = [System.Drawing.StringAlignment]::Center
            $g.DrawString('FlashLink', $font, $ink,
                (New-Object System.Drawing.RectangleF(0, (126 * $super), $hi.Width, (40 * $super))), $format)
        } finally {
            $format.Dispose()
            $ink.Dispose()
            $font.Dispose()
        }
    } finally {
        $g.Dispose()
        $fonts.Dispose()
    }

    $dir = Split-Path -Parent $Path
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $out = New-Object System.Drawing.Bitmap($Width, $Height, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $og = [System.Drawing.Graphics]::FromImage($out)
    try {
        $og.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $og.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $og.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
        $og.Clear([System.Drawing.Color]::Transparent)
        $og.DrawImage($hi, (New-Object System.Drawing.Rectangle(0, 0, $Width, $Height)))
    } finally {
        $og.Dispose()
        $hi.Dispose()
    }
    try {
        $out.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $out.Dispose()
    }
    Write-Host "Wrote PNG: $Path ($Width x $Height)"
}

# 1. Master high-res preview PNG
Write-PngFile -Path (Join-Path $Root 'design\icon\flashlink-icon-1024.png') -Size 1024 -Kind 'tile'

# 2. Windows EXE, Flutter host control panel, and Windows system tray ICOs
$appSizes = @(16, 20, 24, 32, 48, 64, 128, 256)
$traySizes = @(16, 20, 24, 32, 48)
$hostAppIco = Join-Path $Root 'crates\host-windows\assets\app_icon.ico'
$flutterAppIco = Join-Path $Root 'apps\flashlink_host\windows\runner\resources\app_icon.ico'
$trayIco = Join-Path $Root 'crates\host-windows\assets\tray_icon.ico'

Write-IcoFile -Path $hostAppIco -Sizes $appSizes -Kind 'tile'
Copy-Item -Force -Path $hostAppIco -Destination $flutterAppIco
Write-Host "Copied ICO: $flutterAppIco"
Write-IcoFile -Path $trayIco -Sizes $traySizes -Kind 'tray'

# 3. Android launcher legacy mipmap PNGs (paired with Adaptive Icon XMLs in apps/android/src/main/res/)
$androidRes = Join-Path $Root 'apps\android\src\main\res'
$densities = @(
    @{ Name = 'mdpi';    Legacy = 48 },
    @{ Name = 'hdpi';    Legacy = 72 },
    @{ Name = 'xhdpi';   Legacy = 96 },
    @{ Name = 'xxhdpi';  Legacy = 144 },
    @{ Name = 'xxxhdpi'; Legacy = 192 }
)
foreach ($d in $densities) {
    Write-PngFile -Path (Join-Path $androidRes "mipmap-$($d.Name)\fl_launcher.png") -Size $d.Legacy -Kind 'tile'
}

# 4. Android TV banner referenced by android:banner in the patched Moonlight manifest
Write-BannerFile -Path (Join-Path $androidRes 'drawable-xhdpi\fl_banner.png')

Write-Host 'All FlashLink icon assets generated successfully.'
