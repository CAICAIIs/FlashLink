import 'dart:math' as math;

import 'package:flashlink/design.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'common.dart';

typedef StreamSize = (int, int);

// Keep desktop choices in sync with the managed MttVDD modes.
const _sizes = <String, List<StreamSize>>{
  '16:9': [(1280, 720), (1600, 900), (1920, 1080), (2560, 1440), (3840, 2160)],
  '16:10': [(1280, 800), (1600, 1000), (1920, 1200), (2560, 1600)],
  '3:2': [(1440, 960), (1920, 1280), (2160, 1440), (3000, 2000)],
  '≈21:9': [(2560, 1080), (3440, 1440)],
  '4:3': [(1024, 768), (1600, 1200), (2048, 1536)],
  '19.5:9': [(1560, 720), (2340, 1080), (2532, 1170), (3120, 1440)],
  '20:9': [(1600, 720), (2400, 1080), (3200, 1440)],
};

extension StreamDimensions on StreamSize {
  String get pixels => '${this.$1}×${this.$2}';

  bool get supported =>
      this.$1 >= 640 &&
      this.$1 <= 3840 &&
      this.$1.isEven &&
      this.$2 >= 480 &&
      this.$2 <= 2160 &&
      this.$2.isEven;

  String get aspect {
    for (final group in _sizes.entries) {
      final (w, h) = group.value.first;
      if ((this.$1 * h - this.$2 * w).abs() * 100 <= this.$2 * w) {
        return group.key;
      }
    }
    return '${(this.$1 / this.$2).toStringAsFixed(2)}:1';
  }
}

// A shortcut must not silently switch a 16:10 or custom desktop back to 16:9.
StreamSize qualityPresetSize(StreamSize selected, {required bool high}) {
  final group = _sizes[selected.aspect];
  if (group == null || !group.contains(selected)) return selected;
  return _nearest(group, high ? 2560 * 1440 : 1920 * 1080);
}

StreamSize _nearest(List<StreamSize> group, int targetPixels) {
  int distance(StreamSize size) => (size.$1 * size.$2 - targetPixels).abs();
  return group.reduce((a, b) => distance(a) <= distance(b) ? a : b);
}

StreamSize? _localChoice(StreamSize local) {
  if (local.supported) return local;
  final (w, h) = local;
  if (w <= 0 || h <= 0) return null;
  final presets = _sizes[local.aspect];
  if (presets != null) return _nearest(presets, w * h);
  // Unusual panels (e.g. 32:9) may have no matching preset. Bound both
  // dimensions with the same scale, then round to even video dimensions.
  final scale = math.min(1.0, math.min(3840 / w, 2160 / h));
  final size = ((w * scale / 2).round() * 2, (h * scale / 2).round() * 2);
  return size.supported ? size : null;
}

class StreamResolutionPicker extends StatefulWidget {
  const StreamResolutionPicker({
    super.key,
    required this.selected,
    required this.onChanged,
  });

  final StreamSize selected;
  final ValueChanged<StreamSize> onChanged;

  @override
  State<StreamResolutionPicker> createState() => _StreamResolutionPickerState();
}

class _StreamResolutionPickerState extends State<StreamResolutionPicker> {
  // Browsing a group must not change the saved resolution.
  String? _filter;
  bool _expanded = false;

  @override
  void didUpdateWidget(StreamResolutionPicker oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.selected != oldWidget.selected) _filter = null;
  }

  void _choose(StreamSize size) {
    if (size != widget.selected) {
      widget.onChanged(size);
    } else if (_filter != null) {
      setState(() => _filter = null);
    }
  }

  @override
  Widget build(BuildContext context) {
    // The display already reports pixels. Window dimensions and DPI scaling
    // would give different results as the user resizes the settings window.
    final view = View.of(context);
    final display = view.platformDispatcher.displays.isEmpty
        ? Size.zero
        : view.display.size;
    final local = (display.width.round(), display.height.round());
    final shortcut = _localChoice(local);
    final selected = widget.selected;
    final aspect = _filter ?? selected.aspect;
    final choices = <StreamSize>{
      ...?_sizes[aspect],
      if (selected.aspect == aspect) selected,
    };
    final palette = FlPalette.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Wrap(
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: 12,
          runSpacing: 8,
          children: [
            if (shortcut != null)
              OutlinedButton.icon(
                onPressed: () => _choose(shortcut),
                icon: const Icon(Icons.desktop_windows_rounded, size: 16),
                label: Text(shortcut == local
                    ? '跟随当前显示屏 · ${local.pixels}'
                    : '本机 ${local.pixels} 超出范围，改用 ${shortcut.pixels}'),
              ),
            TextButton.icon(
              onPressed: () => setState(() {
                _expanded = !_expanded;
                _filter = null;
              }),
              label: const Text('其他分辨率'),
              icon: Icon(_expanded ? Icons.expand_less : Icons.expand_more),
            ),
            if (_expanded)
              TextButton(
                onPressed: () async {
                  final size = await _customSize(context, selected);
                  if (mounted && size != null) _choose(size);
                },
                child: const Text('自定义分辨率'),
              ),
          ],
        ),
        const SizedBox(height: 6),
        if (_expanded) ...[
          Wrap(
            spacing: 6,
            children: [
              for (final ratio in {..._sizes.keys, selected.aspect})
                ChoiceChip(
                  label: Text(ratio),
                  selected: ratio == aspect,
                  selectedColor: palette.pinkSoft,
                  showCheckmark: false,
                  onSelected: (_) => setState(() => _filter = ratio),
                ),
            ],
          ),
          Wrap(
            spacing: 8,
            children: [
              for (final size in choices)
                ChoiceChip(
                  label: Text(size.pixels),
                  selected: selected == size,
                  selectedColor: palette.pinkSoft,
                  onSelected: (_) => _choose(size),
                ),
            ],
          ),
          const SizedBox(height: 6),
        ],
        Text(
          '当前 ${selected.pixels} · ${selected.aspect}。建议与被控电脑桌面比例一致，减少黑边。',
          style: TextStyle(color: palette.muted, fontSize: 12.5),
        ),
      ],
    );
  }
}

Future<StreamSize?> _customSize(BuildContext context, StreamSize selected) {
  final form = GlobalKey<FormState>();
  var (width, height) = selected;
  Widget dimension(
      String label, int initial, int min, int max, ValueChanged<int> save) {
    return Expanded(
      child: TextFormField(
        initialValue: '$initial',
        keyboardType: TextInputType.number,
        inputFormatters: [FilteringTextInputFormatter.digitsOnly],
        decoration: flInputDecoration(context, labelText: label),
        validator: (text) {
          final n = int.tryParse(text ?? '');
          return n != null && n.isEven && n >= min && n <= max
              ? null
              : '请输入 $min–$max 的偶数';
        },
        onSaved: (text) => save(int.parse(text!)),
      ),
    );
  }

  return showDialog<StreamSize>(
    context: context,
    builder: (context) => FlModalDialog(
      icon: Icons.aspect_ratio_rounded,
      title: '自定义分辨率',
      subtitle: '设置下次连接的串流尺寸，电脑桌面分辨率保持不变。',
      maxWidth: 480,
      actions: [
        OutlinedButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('取消'),
        ),
        FilledButton(
          onPressed: () {
            if (!form.currentState!.validate()) return;
            form.currentState!.save();
            Navigator.pop(context, (width, height));
          },
          child: const Text('保存分辨率'),
        ),
      ],
      child: Form(
        key: form,
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            dimension('宽度（像素）', width, 640, 3840, (n) => width = n),
            const SizedBox(width: 16),
            dimension('高度（像素）', height, 480, 2160, (n) => height = n),
          ],
        ),
      ),
    ),
  );
}
