// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.net.URI;
import java.util.Locale;

/** Parse a GameStream base endpoint without performing DNS during validation. */
final class FlashLinkWanAddress {
    final String host;
    final int port;

    private FlashLinkWanAddress(String host, int port) {
        this.host = host;
        this.port = port;
    }

    static FlashLinkWanAddress parse(String input, int defaultPort) {
        String value = input.trim();
        if (value.isEmpty() || value.length() > 261 || value.indexOf('%') >= 0) throw invalid();
        boolean bareIpv6 = !value.startsWith("[") && value.indexOf(':') != value.lastIndexOf(':');
        if (bareIpv6) value = "[" + value + "]";
        URI uri;
        try {
            uri = new URI("https://" + value).parseServerAuthority();
        } catch (java.net.URISyntaxException e) {
            throw invalid();
        }
        String host = uri.getHost();
        if (host == null || uri.getRawUserInfo() != null || !uri.getRawPath().isEmpty()
                || uri.getRawQuery() != null || uri.getRawFragment() != null || value.endsWith(":")) throw invalid();
        if (host.startsWith("[")) {
            host = host.substring(1, host.length() - 1);
            if (host.equals("::") || host.equals("::1")) throw invalid();
        } else if (host.matches("[0-9.]+")) {
            String[] parts = host.split("\\.", -1);
            if (parts.length != 4 || parts[0].equals("0") || parts[0].equals("127")) throw invalid();
            for (String part : parts) {
                if (!part.matches("0|[1-9][0-9]{0,2}") || Integer.parseInt(part) > 255) throw invalid();
            }
        } else if (!host.contains(".") || host.toLowerCase(Locale.ROOT).endsWith(".localhost")) {
            throw invalid();
        }
        int port = uri.getPort() == -1 ? defaultPort : uri.getPort();
        if (port < 1032 || port > 65514) throw invalid();
        return new FlashLinkWanAddress(host, port);
    }

    private static IllegalArgumentException invalid() {
        return new IllegalArgumentException("请输入 IP 或域名。端口范围为 1032–65514，IPv6 带端口时请用方括号。");
    }
}
