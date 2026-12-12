// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.app.AlertDialog;
import android.content.Context;
import android.view.View;
import android.widget.AdapterView;
import android.widget.ArrayAdapter;
import android.widget.ListView;
import android.widget.Spinner;

import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.function.BiConsumer;
import java.util.function.Consumer;
import java.util.function.Predicate;

/** Same screen shortcuts and aspect groups before and during streaming. */
final class FlashLinkResolutionPicker {
    private FlashLinkResolutionPicker() {}

    static void show(Context context, boolean overVideo, List<String> sizes, String selected,
                     FlashLinkVideoMode panel, FlashLinkVideoMode.Desktop desktop,
                     Predicate<FlashLinkVideoMode> supported, BiConsumer<String, Boolean> choose) {
        List<String> labels = new ArrayList<>();
        List<Consumer<AlertDialog>> actions = new ArrayList<>();

        // Only shortcuts are bounded by the reference screen. Supersampling is a manual choice.
        for (FlashLinkVideoMode screen : new FlashLinkVideoMode[]{panel, desktop == null ? null : desktop.mode}) {
            if (screen == null) continue;
            boolean local = screen == panel;
            String size = local && desktop != null ? desktop.localShortcut(screen, sizes, supported)
                    : screen.nearestSize(sizes, screen, supported);
            if (size == null) continue;
            int title = local ? R.string.fl_resolution_local : R.string.fl_resolution_remote;
            if (!size.equals(screen.value())) {
                title = local ? R.string.fl_resolution_local_ratio : R.string.fl_resolution_remote_ratio;
            }
            labels.add(context.getString(title) + "  ·  " + FlashLinkVideoMode.parse(size).pixels());
            actions.add(menu -> {
                menu.dismiss();
                choose.accept(size, local);
            });
        }
        labels.add(context.getString(R.string.fl_resolution_manual) + "   ›");
        actions.add(menu -> showManual(context, overVideo, FlashLinkVideoMode.groups(sizes, selected, desktop),
                selected, size -> {
                    menu.dismiss();
                    choose.accept(size, false);
                }));
        AlertDialog menu = FlashLinkDesign.dialogBuilder(context, overVideo)
                .setTitle(R.string.fl_resolution_title).setNegativeButton(android.R.string.cancel, null)
                .setItems(labels.toArray(new String[0]), null).show();
        menu.getListView().setOnItemClickListener((list, view, i, id) -> actions.get(i).accept(menu));
    }

    private static void showManual(Context context, boolean overVideo, Map<String, List<String>> groups,
                                   String selected, Consumer<String> choose) {
        AlertDialog.Builder builder = FlashLinkDesign.dialogBuilder(context, overVideo);
        List<List<String>> sizes = new ArrayList<>(groups.values());
        List<String> names = new ArrayList<>();
        groups.forEach((aspect, group) -> {
            String label = aspect.isEmpty() ? context.getString(R.string.fl_resolution_other) : aspect;
            names.add(label + "   ·   " + context.getString(R.string.fl_resolution_count, group.size())
                    + (group.contains(selected) ? "   ✓" : ""));
        });
        Spinner ratio = new Spinner(builder.getContext(), Spinner.MODE_DROPDOWN);
        ratio.setMinimumHeight(FlashLinkDesign.dp(context, 56));
        ratio.setAdapter(new ArrayAdapter<>(builder.getContext(), android.R.layout.simple_spinner_dropdown_item, names));
        ArrayAdapter<String> rows = new ArrayAdapter<>(builder.getContext(), android.R.layout.select_dialog_singlechoice);
        AlertDialog dialog = builder.setCustomTitle(ratio)
                .setSingleChoiceItems(rows, -1, (d, i) -> {
                    d.dismiss();
                    choose.accept(sizes.get(ratio.getSelectedItemPosition()).get(i));
                })
                .setNegativeButton(R.string.fl_settings_back, null).show();
        ListView list = dialog.getListView();
        ratio.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener() {
            @Override public void onItemSelected(AdapterView<?> parent, View view, int index, long id) {
                List<String> group = sizes.get(index);
                rows.setNotifyOnChange(false);
                rows.clear();
                for (String size : group) rows.add(FlashLinkVideoMode.parse(size).label());
                list.clearChoices();
                rows.notifyDataSetChanged();
                int current = group.indexOf(selected);
                if (current >= 0) list.setItemChecked(current, true);
                list.setSelection(Math.max(0, current));
            }
            @Override public void onNothingSelected(AdapterView<?> parent) {}
        });
    }
}
