package com.mirukusora26.sbe.chat;

import java.io.BufferedReader;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.NoSuchFileException;
import java.nio.file.Path;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.regex.Pattern;

/** 파일에 선언된 순서를 유지한 채 AI 제공자와 모델을 고른다. */
final class AiChatSettings {
    private static final List<String> KEY_NAMES = List.of("OPENAI_API_KEY", "ANTHROPIC_API_KEY", "CLAUDE_API_KEY");
    private static final Set<String> MODEL_NAMES = Set.of("OPENAI_MODEL", "ANTHROPIC_MODEL", "CLAUDE_MODEL");
    private static final Pattern ASSIGNMENT = Pattern.compile("^\\s*(?:export\\s+)?([A-Z_][A-Z0-9_]*)\\s*[:=]\\s*(.*)$");
    private static final Pattern UNQUOTED_COMMENT = Pattern.compile("\\s+#.*$");
    private static final Pattern KEY_VALUE = Pattern.compile("[A-Za-z0-9._~-]{1,1024}");

    enum Provider { OPENAI, CLAUDE }

    final Provider provider;
    final String apiKey;
    final String model;

    private AiChatSettings(String variable, String apiKey, Map<String, String> file, Map<String, String> environment) {
        this.provider = "OPENAI_API_KEY".equals(variable) ? Provider.OPENAI : Provider.CLAUDE;
        this.apiKey = apiKey;
        this.model = switch (provider) {
            case OPENAI -> firstValue(environment.get("OPENAI_MODEL"), file.get("OPENAI_MODEL"), "gpt-6.1-terra");
            case CLAUDE -> firstValue(environment.get("ANTHROPIC_MODEL"), environment.get("CLAUDE_MODEL"),
                    file.get("ANTHROPIC_MODEL"), file.get("CLAUDE_MODEL"), "claude-haiku-5-5");
        };
    }

    /** 파일에 있는 이름의 순서가 우선이며 프로세스 환경변수는 같은 이름의 값을 덮어쓸 수 있다. */
    static AiChatSettings load(Path dotenv, Map<String, String> environment) throws IOException {
        Map<String, String> models = new LinkedHashMap<>();
        String selectedName = null;
        String selectedValue = null;
        try (BufferedReader reader = Files.newBufferedReader(dotenv)) {
            String line;
            while ((line = reader.readLine()) != null) {
                var match = ASSIGNMENT.matcher(line.startsWith("\uFEFF") ? line.substring(1) : line);
                if (!match.matches()) continue;
                String name = match.group(1);
                if (selectedName == null && KEY_NAMES.contains(name)) {
                    String value = firstValue(environment.get(name), literal(match.group(2)));
                    if (validKey(value)) {
                        selectedName = name;
                        selectedValue = value;
                    }
                } else if (MODEL_NAMES.contains(name)) {
                    String value = literal(match.group(2));
                    if (!value.isEmpty()) models.putIfAbsent(name, value);
                }
            }
        } catch (NoSuchFileException ignored) {
            // 컨테이너나 서비스 관리자는 파일 없이 환경변수만 주입할 수 있다.
        }

        if (selectedName != null) return new AiChatSettings(selectedName, selectedValue, models, environment);
        for (String name : KEY_NAMES) {
            String value = firstValue(environment.get(name));
            if (validKey(value)) return new AiChatSettings(name, value, models, environment);
        }
        return null;
    }

    /** .env의 작은따옴표·큰따옴표와 인라인 주석만 해석한다. 셸이나 변수 참조를 실행하지 않는다. */
    private static String literal(String raw) {
        String value = raw.strip();
        if (value.isEmpty() || value.startsWith("#")) return "";
        char first = value.charAt(0);
        if (first != '\'' && first != '"') return UNQUOTED_COMMENT.matcher(value).replaceFirst("").strip();

        int end = value.indexOf(first, 1);
        if (end < 0) return "";
        String after = value.substring(end + 1).strip();
        return after.isEmpty() || after.startsWith("#") ? value.substring(1, end).strip() : "";
    }

    private static boolean validKey(String value) {
        return KEY_VALUE.matcher(value).matches();
    }

    private static String firstValue(String... candidates) {
        for (String candidate : candidates) {
            if (candidate != null && !candidate.isBlank()) return candidate.strip();
        }
        return "";
    }
}
