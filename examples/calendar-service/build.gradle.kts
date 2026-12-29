plugins {
    java
    id("org.springframework.boot") version "4.2.0"
    id("io.spring.dependency-management") version "1.1.7"
}

// GHSA-hjgg-fgrg-v37h 수정 버전이 Spring Boot BOM에 반영될 때까지 사용한다.
extra["tomcat.version"] = "11.0.30"

java {
    toolchain.languageVersion = JavaLanguageVersion.of(25)
}

repositories {
    mavenCentral()
    exclusiveContent {
        forRepository {
            maven {
                name = "sbeStarter"
                url = uri(providers.gradleProperty("sbeStarterRepository").orElse(
                    layout.projectDirectory.dir("../../sbe-spring-boot-starter/build/repository").asFile.toURI()
                        .toString()).get())
            }
        }
        filter { includeModule("com.mirukusora26.sbe", "sbe-spring-boot-starter") }
    }
}

dependencies {
    implementation("com.mirukusora26.sbe:sbe-spring-boot-starter:0.3.0")
    implementation("org.springframework.boot:spring-boot-starter-webmvc")
}
