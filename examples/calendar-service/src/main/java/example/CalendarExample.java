package example;

import com.mirukusora26.sbe.starter.CoreCalendarClient;
import com.mirukusora26.sbe.starter.SubBackend;
import java.util.Map;
import org.springframework.boot.builder.SpringApplicationBuilder;
import org.springframework.boot.autoconfigure.SpringBootApplication;
import org.springframework.context.annotation.Bean;
import org.springframework.web.server.ResponseStatusException;

/** 별도 Java 서비스에서 공용 일정 API로 학급 보강 일정을 등록하는 예제다. */
@SpringBootApplication
public class CalendarExample {
    @Bean
    SubBackend subBackend() {
        return new SubBackend("calendar-example");
    }

    /** 인수는 원본 ID, 학급 ID, 시작 Unix 초, 종료 Unix 초, 제목 순서다. */
    public static void main(String[] args) {
        if (args.length != 5) {
            throw new IllegalArgumentException("Usage: <original-id> <class-id> <start> <end> <title>");
        }
        var event = new CoreCalendarClient.ClassEvent(Long.parseLong(args[1]), args[4], null,
                Long.parseLong(args[2]), Long.parseLong(args[3]), false);
        try (var app = new SpringApplicationBuilder(CalendarExample.class)
                .properties(Map.of("server.address", "127.0.0.1", "server.port", "0")).run()) {
            var client = app.getBean(CoreCalendarClient.class);
            try {
                var stored = client.create(args[0], event);
                System.out.printf("calendar-event %d %d%n", stored.id(), stored.revision());
            } catch (ResponseStatusException e) {
                System.out.printf("calendar-error %d%n", e.getStatusCode().value());
                throw e;
            }
        }
    }
}
