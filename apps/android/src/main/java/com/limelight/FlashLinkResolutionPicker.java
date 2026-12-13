// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import android.content.Context;

import java.util.List;
import java.util.function.Consumer;

/** The same single list before and during streaming. */
final class FlashLinkResolutionPicker {
    private FlashLinkResolutionPicker() {}

    static void show(Context context, boolean overVideo, List<FlashLinkVideoMode.Choice> choices,
                     FlashLinkVideoMode.Choice selected, Consumer<FlashLinkVideoMode.Choice> choose) {
        String[] labels = new String[choices.size()];
        int checked = -1;
        for (int i = 0; i < choices.size(); i++) {
            FlashLinkVideoMode.Choice choice = choices.get(i);
            labels[i] = choice.pickerLabel();
            if (choice.selectedBy(selected)) checked = i;
        }
        FlashLinkDesign.dialogBuilder(context, overVideo)
                .setTitle(R.string.fl_resolution_title)
                .setNegativeButton(android.R.string.cancel, null)
                .setSingleChoiceItems(labels, checked, (dialog, index) -> {
                    dialog.dismiss();
                    choose.accept(choices.get(index));
                }).show();
    }
}
