// SPDX-License-Identifier: GPL-3.0-only
package com.limelight;

import java.net.URI;
import java.net.URISyntaxException;
import java.nio.charset.StandardCharsets;

/** One TURN/UDP endpoint. Credentials only pass from private storage to the native bridge. */
final class FlashLinkTurn {
    final String host, username, password;
    final int port;
    final boolean relayOnly;

    FlashLinkTurn(String host, int port, String username, String password, boolean relayOnly) {
        String address = host.contains(":") && !host.startsWith("[") ? "[" + host + "]" : host;
        URI uri = endpoint(address);
        if (uri.getPort() != -1 || port < 1 || port > 65535) throw invalid();
        String literal = uri.getHost();
        this.host = literal.startsWith("[") ? literal.substring(1, literal.length() - 1) : literal;
        if (this.host.length() > 253) throw invalid();
        this.port = port;
        if (!validCredential(username) || !validCredential(password))
            throw new IllegalArgumentException("请输入有效的 TURN 用户名和密码。");
        this.username = username;
        this.password = password;
        this.relayOnly = relayOnly;
    }

    static FlashLinkTurn fromInput(String address, String username, String password, boolean relayOnly) {
        String value = address.trim();
        if (value.startsWith("turn:")) value = value.substring(5);
        if (value.endsWith("?transport=udp")) value = value.substring(0, value.indexOf('?'));
        URI uri = endpoint(value);
        return new FlashLinkTurn(uri.getHost(), uri.getPort() == -1 ? 3478 : uri.getPort(), username, password, relayOnly);
    }

    String address() {
        return (host.contains(":") ? "[" + host + "]" : host) + ":" + port;
    }

    private static URI endpoint(String address) {
        if (address.length() > 261 || address.contains("%") || address.endsWith(":")) throw invalid();
        try {
            URI uri = new URI("turn://" + address).parseServerAuthority();
            if (uri.getHost() == null || uri.getRawUserInfo() != null || !uri.getRawPath().isEmpty()
                    || uri.getRawQuery() != null || uri.getRawFragment() != null) throw invalid();
            return uri;
        } catch (URISyntaxException e) { throw invalid(); }
    }

    private static boolean validCredential(String value) {
        if (value.isEmpty() || value.getBytes(StandardCharsets.UTF_8).length > 255) return false;
        for (int i = 0; i < value.length(); i++) if (Character.isISOControl(value.charAt(i))) return false;
        return true;
    }

    private static IllegalArgumentException invalid() {
        return new IllegalArgumentException("请输入 TURN/UDP 服务器地址，例如 turn.example.org:3478。");
    }
}
