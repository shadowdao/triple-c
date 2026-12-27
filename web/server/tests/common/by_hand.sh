# What follows is the same for every script of this test. Before it: `vmid`, `of`, the VM's
# description, `name`, that of this script, and `snapshot`. After it: what to do.
# Read and tested in tests/by_hand.rs, with stand-ins for the commands of the node.
set -u
# A folder in memory: nothing is written to the node's disk.
run=${TCW_RUN:-/run} logs=${TCW_LOGS:-/var/log/vzdump} longest=${TCW_LONGEST:-900}

stop() {
    echo "NOT DONE, $name: $*" >&2
    exit 1
}

config() { timeout 30 qm config "$vmid" 2> /dev/null; }

state() { timeout 30 qm status "$vmid" 2> /dev/null; }

# The number may belong to somebody else by now, whenever this is run. Notes the lock too.
is_ours() {
    local all now
    all=$(config) || stop "there is no VM $vmid"
    now=$(sed -n 's/^description: //p' <<< "$all")
    lock=$(sed -n 's/^lock: //p' <<< "$all")
    [ "${now%\%0A}" = "$of" ] || stop "VM $vmid is not the one of this test; nothing more is done"
}

# The names that ZFS has for the two disks of the VM.
find_disks() {
    local volume path
    disks=()
    for volume in $(config | sed -n 's/^scsi[01]: \([^,]*\).*/\1/p'); do
        path=$(timeout 30 pvesm path "$volume") || stop "no path for $volume"
        [[ $path =~ ^/dev/zvol/.*/vm-$vmid-disk-[0-9]+$ ]] || stop "$volume is not one of its disks on ZFS"
        disks+=("${path#/dev/zvol/}")
    done
    [ "${#disks[@]}" = 2 ] || stop "it has ${#disks[@]} disks and not 2"
}

unlock() {
    is_ours
    [ "$lock" = rollback ] || stop "it is not locked by a rollback, but: '$lock'"
    # Before anybody goes back again, since both are of then after that.
    (find_disks && for disk in "${disks[@]}"; do
        written=$(timeout 30 zfs get -Hpo value "written@$snapshot" "$disk") || written='?'
        case $written in
            0) echo "had gone back: $disk" ;;
            *) echo "had not gone back, or was not seen: $disk ($written bytes since the snapshot)" ;;
        esac
    done) 2> /dev/null || echo "which disks had gone back cannot be seen here"
    is_ours
    [ "$lock" = rollback ] || stop "the lock is another one now"
    timeout 60 qm unlock "$vmid" || stop "it was not unlocked"
}

hide_snapshot() {
    is_ours
    find_disks
    for disk in "${disks[@]}"; do
        is_ours
        timeout 60 zfs snapshot "$disk@by-hand" || stop "no snapshot of $disk"
    done
}

remove_hidden_snapshot() {
    is_ours
    find_disks
    for disk in "${disks[@]}"; do
        timeout 30 zfs list -H -t snapshot "$disk@by-hand" > /dev/null 2>&1 || continue
        is_ours
        timeout 60 zfs destroy "$disk@by-hand" || stop "it stays: $disk@by-hand"
    done
}

# There is one for the whole node, which each vzdump has as long as it runs.
no_other_backup() {
    [ ! -e "$run/vzdump.lock" ] || flock -n "$run/vzdump.lock" true ||
        stop "another backup is running on this node; try again after it"
}

end_backup() {
    trap '' HUP INT TERM
    if kill "$backup" 2> /dev/null; then
        for _ in {1..300}; do
            kill -0 "$backup" 2> /dev/null || break
            sleep 0.2
        done
        kill -0 "$backup" 2> /dev/null && echo "STILL RUNNING: the backup of VM $vmid, process $backup" >&2
    fi
    rm -rf "$folder"
    rm -f "$logs/qemu-$vmid.log"
}

# Backs the VM up into nothing, with the lock that every backup has, and waits for the end.
# With --stdout Proxmox refuses a storage, which its settings may name, and without --dumpdir
# it writes its log to the storage `local`: so that is the folder in memory. The archive goes
# through a pipe, as it does to a compressor.
back_up() { # MODE
    local was_locked=
    no_other_backup
    folder=$(mktemp -d "$run/triple-c-live-XXXXXX") || stop "no folder in $run"
    is_ours
    timeout "$longest" vzdump "$vmid" --mode "$1" --bwlimit 102400 --lockwait 0 --stdout \
        --dumpdir "$folder" --notification-mode legacy-sendmail \
        2> "$folder/said" > >(exec cat > /dev/null) &
    backup=$!
    trap end_backup EXIT
    trap 'exit 1' HUP INT TERM
    while kill -0 "$backup" 2> /dev/null; do
        if [ -z "$was_locked" ] && config | grep -qx "lock: backup"; then
            was_locked=yes
            echo "the backup has VM $vmid locked"
            [ "$1" = snapshot ] || echo "NOW make the file $name.done, while this goes on"
        fi
        [ "$SECONDS" -lt $((longest + 60)) ] || stop "the backup does not end"
        sleep 0.2
    done
    wait "$backup" || { cat "$folder/said" >&2; stop "the backup failed"; }
    echo "the backup is over"
}

back_up_one_that_is_off() {
    is_ours
    [ "$(state)" = "status: stopped" ] || stop "it is not off, but: $(state)"
    back_up stop
}

# If the VM is on again by then, it stays on: this mode stops none, and is `stop` for one that is off.
back_up_once_it_is_off() {
    local now
    is_ours
    no_other_backup
    echo "NOW make the file $name.done, while this goes on"
    until now=$(state) || stop "there is no VM $vmid any more"; [ "$now" = "status: stopped" ]; do
        [ "$SECONDS" -lt "$longest" ] || stop "it was not switched off"
        sleep 0.1
    done
    back_up snapshot
}

look_for_rest() {
    local rest
    config > /dev/null && stop "there is a VM $vmid, of this test or of somebody else"
    rest=$( (timeout 60 zfs list -H -t all -o name; timeout 60 lvs --noheadings -o lv_name) 2> /dev/null |
        grep "vm-$vmid-")
    [ -z "$rest" ] || stop "this is left: $rest"
    echo "nothing is left"
}
