import com.google.protobuf.gradle.id
import com.google.protobuf.gradle.proto

buildscript {
    configurations.classpath { resolutionStrategy.force("org.apache.commons:commons-lang3:3.21.0") }
}

plugins {
    java
    id("org.springframework.boot") version "4.2.0"
    id("io.spring.dependency-management") version "1.1.7"
    id("com.google.protobuf") version "0.9.6"
}

group = "com.mirukusora26"
version = "0.0.1-SNAPSHOT"
description = "SBackEnd"

// GHSA-hjgg-fgrg-v37h 수정 버전이 Spring Boot BOM에 반영될 때까지 사용한다.
extra["tomcat.version"] = "11.0.30"

springBoot {
    mainClass.set("com.mirukusora26.sbe.SBackEndApplication")
}

java {
    toolchain {
        languageVersion = JavaLanguageVersion.of(25)
    }
}

repositories {
    mavenCentral()
}

dependencies {
    implementation("org.springframework.boot:spring-boot-starter-webmvc")
    implementation("org.springframework.boot:spring-boot-starter-security")
    implementation("org.springdoc:springdoc-openapi-starter-webmvc-ui:3.2.1")
    implementation("com.google.guava:guava:33.7.2-jre")
    implementation("io.grpc:grpc-stub")
    implementation("io.grpc:grpc-protobuf")
    implementation("io.grpc:grpc-services") // 표준 gRPC Health의 Java 클라이언트
    runtimeOnly("io.grpc:grpc-netty")
    developmentOnly("org.springframework.boot:spring-boot-docker-compose")

    testImplementation("org.springframework.boot:spring-boot-starter-webmvc-test")
    testRuntimeOnly("org.springframework.boot:spring-boot-security-test")
    testRuntimeOnly("org.junit.platform:junit-platform-launcher")
}

sourceSets {
    named("main") {
        proto {
            // Java 빌드에서 .proto 파일을 읽는다.
            srcDir("contract/proto")
        }
    }
}

protobuf {
    plugins {
        id("grpc")
    }
}

tasks.withType<Test> {
    useJUnitPlatform()
}
