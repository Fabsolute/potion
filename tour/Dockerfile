# The tour's server. Build it from the repository's root:
#   docker build -f tour/Dockerfile -t potion-tour .
FROM rust:1-slim-trixie AS build
WORKDIR /potion
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY lib lib
COPY packages/web/src packages/web/src
COPY packages/web/sessions.sql packages/web/
COPY tour/Cargo.toml tour/Cargo.lock tour/build.rs tour/
COPY tour/src tour/src
COPY tour/runtime tour/runtime
# (How many cores the build may use; empty: all.)
ARG JOBS
RUN cd tour && cargo build --release --locked ${JOBS:+--jobs $JOBS}

FROM erlang:29-slim
COPY --from=build /potion/tour/target/release/potion-tour /usr/local/bin/
WORKDIR /tour
COPY tour/tour.toml ./
COPY tour/web web
COPY tour/lessons lessons
ENV TOUR_CONTENT=/tour TOUR_EBIN=/tour/ebin TOUR_ADDRESS=0.0.0.0:8080
# (`check` runs every lesson: an image with a broken lesson is not made.)
ARG JOBS
RUN potion-tour prepare && TOUR_SLOTS=$JOBS potion-tour check
EXPOSE 8080
# Starts as root to give each run a user of its own; compose.yaml leaves it
# only the rights for that.
CMD ["potion-tour", "serve"]
